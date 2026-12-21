//! List search and sort commands: lsearch, lsort.

use crate::error::{Error, Result};
use crate::interp::error_code as ec;
use crate::interp::{glob_match, Interp};
use crate::value::Value;

use super::list::{
    bad_index, bail_code, bail_tcl, code_err, data_words, lookup_prefix, must_be, parse_tcl_index,
    scan_tcl_int, set_error_code, strict_list, tcl_err, tcl_get_int, trim_tcl_space,
};

/// The lsearch option table, in tclsh 8.6.17's order. `-bool`, `-command`
/// and `-stride` are rtcl extensions: accepted (and prefix-matched), but
/// matching tclsh they never appear in the bad-option error message.
static LSEARCH_OPTIONS: std::sync::LazyLock<Vec<&'static str>> =
    std::sync::LazyLock::new(|| data_words(include_str!("data/lsearch_options.txt")));

fn opt_arg(interp: &mut Interp, i: usize, limit: usize, msg: &str) -> Result<usize> {
    if i >= limit {
        Err(code_err(interp, ec::TCL_ARGUMENT_MISSING, msg))
    } else {
        Ok(i + 1)
    }
}

fn parse_index_list(interp: &mut Interp, v: &Value) -> Result<Vec<IndexSpec>> {
    strict_list(interp, v)?
        .iter()
        .map(|iv| validate_index_spec(interp, iv.as_str()))
        .collect()
}

fn value_number_err(interp: &mut Interp, kind: &str, s: &str) -> Error {
    code_err(
        interp,
        ec::TCL_VALUE_NUMBER,
        format!("expected {kind} but got \"{s}\""),
    )
}

fn parse_stride(interp: &mut Interp, s: &str, min: i64, code: &str) -> Result<i64> {
    let wide = tcl_get_int(s).ok_or_else(|| value_number_err(interp, "integer", s))?;
    if wide < min {
        bail_code!(interp, code, "stride length must be at least {min}");
    }
    Ok(wide)
}

fn wide_of(item: &Value) -> Result<i64> {
    tcl_get_int(item.as_str())
        .ok_or_else(|| tcl_err(format!("expected integer but got \"{}\"", item.as_str())))
}

fn real_of(item: &Value) -> Result<f64> {
    parse_tcl_double(item.as_str()).ok_or_else(|| {
        tcl_err(format!(
            "expected floating-point number but got \"{}\"",
            item.as_str()
        ))
    })
}

/// `lsearch <list> <pattern>`（无选项默认 -glob/ascii/返回首命中下标）
/// ——3 词折叠 op 与命令面共用（列表严格解析、lazy 视图、匹配语义同源）。
pub(crate) fn lsearch_default(
    interp: &mut Interp,
    list_v: &Value,
    pat_v: &Value,
) -> Result<Value> {
    let items = if list_v.lazy_len().is_some() {
        None
    } else {
        Some(strict_list(interp, list_v)?)
    };
    let pat = pat_v.as_str();
    if let Some(items) = &items {
        for (i, item) in items.iter().enumerate() {
            if glob_match(pat, item.as_str()) {
                return Ok(Value::from_int(i as i64));
            }
        }
    } else {
        let n = list_v.lazy_len().unwrap_or(0);
        for i in 0..n {
            let item = list_v.lazy_get(i).unwrap_or_else(Value::empty);
            if glob_match(pat, item.as_str()) {
                return Ok(Value::from_int(i as i64));
            }
        }
    }
    Ok(Value::from_int(-1))
}

pub fn cmd_lsearch(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    /// lsearch source: ordinary list or lazy series/concat view.
    struct SearchList {
        items: Option<Vec<Value>>,
        src: Value,
    }
    impl SearchList {
        fn len(&self) -> usize {
            self.items
                .as_ref()
                .map_or_else(|| self.src.lazy_len().unwrap_or(0), Vec::len)
        }
        fn get(&self, i: usize) -> Value {
            match &self.items {
                Some(v) => v.get(i).cloned().unwrap_or_else(Value::empty),
                None => self.src.lazy_get(i).unwrap_or_else(Value::empty),
            }
        }
        fn range(&self, a: usize, b: usize) -> Vec<Value> {
            (a..b.min(self.len())).map(|i| self.get(i)).collect()
        }
    }

    if args.len() < 3 {
        return Err(Error::wrong_args_with_usage(
            "lsearch",
            1,
            args.len(),
            "?-option value ...? list pattern",
        ));
    }

    #[derive(PartialEq, Clone, Copy)]
    enum Mode {
        Exact,
        Glob,
        Regexp,
        Sorted,
    }
    #[derive(PartialEq, Clone, Copy)]
    enum DataType {
        Ascii,
        Dictionary,
        Integer,
        Real,
    }

    let mut mode = Mode::Glob;
    let mut data = DataType::Ascii;
    let mut increasing = true;
    let mut all = false;
    let mut inline = false;
    let mut subindices = false;
    let mut not_match = false;
    let mut nocase = false;
    let mut bisect = false;
    let mut bool_mode = false;
    let mut command: Option<String> = None;
    let mut stride: i64 = 1;
    let mut start_str: Option<String> = None;
    let mut index_specs: Vec<IndexSpec> = Vec::new();

    // Option loop: tclsh parses options in positions 1..objc-2 only, and
    // every argument there must match the option table (prefix matching).
    let limit = args.len() - 3;
    let mut i = 1usize;
    macro_rules! opt_value {
        ($msg:expr) => {{
            i = opt_arg(interp, i, limit, $msg)?;
            &args[i]
        }};
    }
    while i < args.len() - 2 {
        let arg = args[i].as_str();
        let opt = match lookup_prefix(LSEARCH_OPTIONS.as_slice(), arg) {
            (Some(one), _) => one,
            (None, ambiguous) => {
                let kind = if ambiguous {
                    "ambiguous option"
                } else {
                    "bad option"
                };
                let list = must_be(
                    LSEARCH_OPTIONS
                        .iter()
                        .copied()
                        .filter(|o| !matches!(*o, "-bool" | "-command")),
                );
                bail_code!(
                    interp,
                    ec::TCL_LOOKUP_INDEX_OPTION,
                    "{kind} \"{arg}\": {list}"
                );
            }
        };
        match opt {
            "-all" => all = true,
            "-ascii" => data = DataType::Ascii,
            "-bisect" => {
                mode = Mode::Sorted;
                bisect = true;
            }
            "-bool" => bool_mode = true,
            "-command" => {
                command = Some(
                    opt_value!("missing value for -command")
                        .as_str()
                        .to_string(),
                )
            }
            "-decreasing" => increasing = false,
            "-dictionary" => data = DataType::Dictionary,
            "-exact" => mode = Mode::Exact,
            "-glob" => mode = Mode::Glob,
            "-increasing" => increasing = true,
            "-index" => {
                let v = opt_value!("\"-index\" option must be followed by list index");
                index_specs = parse_index_list(interp, v)?;
            }
            "-inline" => inline = true,
            "-integer" => data = DataType::Integer,
            "-nocase" => nocase = true,
            "-not" => not_match = true,
            "-real" => data = DataType::Real,
            "-regexp" => mode = Mode::Regexp,
            "-sorted" => mode = Mode::Sorted,
            "-start" => start_str = Some(opt_value!("missing starting index").as_str().to_string()),
            "-stride" => {
                let v = opt_value!("\"-stride\" option must be followed by stride length");
                stride = parse_stride(interp, v.as_str(), 1, ec::TCL_OPERATION_LSEARCH_BADSTRIDE)?;
            }
            "-subindices" => subindices = true,
            _ => unreachable!(),
        }
        i += 1;
    }

    if subindices && index_specs.is_empty() {
        set_error_code(interp, ec::TCL_OPERATION_LSEARCH_BAD_OPTION_MIX);
        return Err(tcl_err("-subindices cannot be used without -index option"));
    }
    if bisect && (all || not_match) {
        set_error_code(interp, ec::TCL_OPERATION_LSEARCH_BAD_OPTION_MIX);
        return Err(tcl_err("-bisect is not compatible with -all or -not"));
    }

    // Compile the regexp before the list parse (tclsh does this to avoid
    // shimmering between the regexp and list reps). Uses the dual engine:
    // fast `regex` crate first, backtracking fallback for patterns the
    // fast engine rejects.
    let pat_val = &args[args.len() - 1];
    #[cfg(feature = "regexp")]
    let re = if mode == Mode::Regexp {
        Some(
            super::regexp_cmds::compile_engine_cached(
                interp,
                pat_val.as_str(),
                nocase,
                false,
                false,
                false,
            )
            .map_err(tcl_err)?,
        )
    } else {
        None
    };

    let src = args[args.len() - 2].clone();
    let items = if src.lazy_len().is_some() {
        None
    } else {
        Some(strict_list(interp, &src)?)
    };
    let list = SearchList { items, src };

    // -stride group sanity; with -index, the leading index value becomes
    // the offset of the compared element within each group (TIP #351).
    let mut group_offset: i64 = 0;
    let index_specs: &[IndexSpec] = if stride > 1 {
        if list.len() as i64 % stride != 0 {
            set_error_code(interp, ec::TCL_OPERATION_LSEARCH_BADSTRIDE);
            return Err(tcl_err("list size must be a multiple of the stride length"));
        }
        if !index_specs.is_empty() {
            group_offset = index_specs[0].decode(stride - 1);
            if group_offset < 0 || group_offset >= stride {
                set_error_code(interp, ec::TCL_OPERATION_LSEARCH_BADINDEX);
                bail_tcl!("when used with \"-stride\", the leading \"-index\" value must be within the group");
            }
            &index_specs[1..]
        } else {
            &index_specs[..]
        }
    } else {
        &index_specs[..]
    };

    // Resolve -start; a start past the end short-circuits ("did not match
    // anything at all") before the pattern is even examined.
    let mut start: i64 = 0;
    if let Some(ref s) = start_str {
        start = parse_tcl_index(s, list.len())
            .ok_or_else(|| bad_index(interp, s))?
            .max(0);
        if start as usize >= list.len() {
            if all || inline {
                return Ok(Value::from_str(""));
            }
            return Ok(Value::from_int(-1));
        }
        if stride > 1 {
            start -= start % stride;
        }
    }

    let pat_str = pat_val.as_str();
    let (mut pat_wide, mut pat_double) = (0i64, 0.0f64);
    if matches!(mode, Mode::Exact | Mode::Sorted) {
        match data {
            DataType::Integer => {
                pat_wide = tcl_get_int(pat_str)
                    .ok_or_else(|| value_number_err(interp, "integer", pat_str))?;
            }
            DataType::Real => {
                pat_double = parse_tcl_double(pat_str)
                    .ok_or_else(|| value_number_err(interp, "floating-point number", pat_str))?;
            }
            _ => {}
        }
    }

    let cmp_pat = |item: &Value| -> Result<i64> {
        Ok(match data {
            DataType::Ascii if nocase => utf_casecmp(pat_str, item.as_str()),
            DataType::Ascii => pat_str.as_bytes().cmp(item.as_str().as_bytes()) as i64,
            DataType::Dictionary => dict_compare(pat_str, item.as_str()),
            DataType::Integer => pat_wide.cmp(&wide_of(item)?) as i64,
            DataType::Real => {
                let d = real_of(item)?;
                if pat_double == d {
                    0
                } else if pat_double < d {
                    -1
                } else {
                    1
                }
            }
        })
    };
    let index_path = |first: i64| {
        let mut path = vec![Value::from_int(first)];
        for spec in index_specs {
            path.push(Value::from_int(spec.decode(list.len() as i64)));
        }
        Value::from_list(&path)
    };
    let item_at = |interp: &mut Interp, ui: usize| -> Result<Value> {
        if index_specs.is_empty() {
            Ok(list.get(ui))
        } else {
            select_from_sublist(interp, &list.get(ui), index_specs)
        }
    };

    let mut index: i64 = -1;
    let mut matched_any = false;
    let mut all_results: Vec<Value> = Vec::new();

    if mode == Mode::Sorted && !all && !not_match {
        // Binary search over sorted data; finds the leftmost match, or
        // (with -bisect) the last element <= pattern.
        let gs = stride;
        let mut lower: i64 = start - gs;
        let mut upper: i64 = list.len() as i64;
        while lower + gs != upper {
            let mut mid = (lower + upper) / 2;
            mid -= mid % gs;
            let ui = (mid + group_offset) as usize;
            let item = item_at(interp, ui)?;
            let cmp = cmp_pat(&item)?;
            if cmp == 0 {
                index = mid;
                if bisect {
                    lower = mid;
                } else {
                    upper = mid;
                }
            } else if (cmp > 0) == increasing {
                lower = mid;
            } else {
                upper = mid;
            }
        }
        if bisect && index < 0 {
            index = lower;
        }
        matched_any = index >= 0;
    } else {
        // Linear scan: equal-only matchers, negation, or -all collection.
        let mut found: i64 = -1;
        let mut p = start;
        while (p as usize) < list.len() {
            let ui = p as usize + group_offset as usize;
            let item = item_at(interp, ui)?;
            let mut m = if let Some(ref cmd) = command {
                // perf-lint:expect(PERF012, reason = "once-per-invocation eval script construction")
                let script = format!(
                    "{} {} {}",
                    cmd,
                    crate::value::tcl_quote(pat_str),
                    crate::value::tcl_quote(item.as_str())
                );
                interp.eval(&script)?.is_true()
            } else {
                match mode {
                    Mode::Sorted | Mode::Exact => cmp_pat(&item)? == 0,
                    Mode::Glob => {
                        if nocase {
                            glob_match(&pat_str.to_lowercase(), &item.as_str().to_lowercase())
                        } else {
                            glob_match(pat_str, item.as_str())
                        }
                    }
                    Mode::Regexp => {
                        #[cfg(feature = "regexp")]
                        {
                            re.as_ref()
                                .map(|eng| eng.is_match(item.as_str()))
                                .unwrap_or(false)
                        }
                        #[cfg(not(feature = "regexp"))]
                        {
                            false
                        }
                    }
                }
            };
            if not_match {
                m = !m;
            }
            if m {
                matched_any = true;
                if !all {
                    found = p;
                    break;
                }
                if inline && stride > 1 && !subindices {
                    let g0 = p as usize;
                    let end = (g0 + stride as usize).min(list.len());
                    all_results.extend(list.range(g0, end));
                } else if inline {
                    let v = if subindices && !index_specs.is_empty() {
                        select_from_sublist(interp, &list.get(ui), &index_specs)?
                    } else {
                        list.get(ui)
                    };
                    all_results.push(v);
                } else if subindices {
                    all_results.push(index_path(p + group_offset));
                } else {
                    all_results.push(Value::from_int(p));
                }
            }
            p += stride;
        }
        index = found;
    }

    if bool_mode {
        return Ok(Value::from_bool(matched_any));
    }
    if all {
        return Ok(Value::from_list(&all_results));
    }
    if !inline {
        return Ok(if subindices {
            index_path(index + group_offset)
        } else {
            Value::from_int(index)
        });
    }
    if index < 0 {
        return Ok(Value::from_str(""));
    }
    if subindices {
        return item_at(interp, (index + group_offset) as usize);
    }
    if stride > 1 {
        let ui = index as usize;
        let end = (ui + stride as usize).min(list.len());
        return Ok(Value::from_list(&list.range(ui, end)));
    }
    Ok(list.get(index as usize))
}

// ============================================================================
// lsort — faithful port of Tcl_LsortObjCmd + MergeLists + SortCompare +
// DictionaryCompare + SelectObjFromSublist (tclCmdIL.c, Tcl 8.6).
// ============================================================================

/// Binary-counter merge sort bucket count (tclCmdIL.c NUM_LISTS).
const NUM_LISTS: usize = 30;

/// Comparison modes (SORTMODE_*). AsciiNc is ascii + -nocase.
#[derive(Clone, Copy, PartialEq)]
enum SortMode {
    Ascii,
    AsciiNc,
    Dictionary,
    Integer,
    Real,
    Command,
}

/// The extracted sort key of one element (collationKey).
enum Key {
    Str(String),
    Wide(i64),
    Real(f64),
    Obj(Value),
}

impl Key {
    fn as_str(&self) -> &str {
        match self {
            Key::Str(s) => s,
            _ => unreachable!("string key expected"),
        }
    }
    fn as_wide(&self) -> i64 {
        match self {
            Key::Wide(n) => *n,
            _ => unreachable!("integer key expected"),
        }
    }
    fn as_real(&self) -> f64 {
        match self {
            Key::Real(f) => *f,
            _ => unreachable!("real key expected"),
        }
    }
    fn as_obj(&self) -> &Value {
        match self {
            Key::Obj(v) => v,
            _ => unreachable!("object key expected"),
        }
    }
}

/// Result representation: either the element itself or its original index
/// (used by -indices and -stride rebuilds).
enum Payload {
    Obj(Value),
    Index(i64),
}

struct SortElement {
    key: Key,
    payload: Payload,
    next: Option<usize>,
}

/// Comparison context threaded through the merges.
struct SortState {
    mode: SortMode,
    increasing: bool,
    unique: bool,
    /// `-command` words (already list-quoted), with room for the two
    /// comparison arguments appended at eval time.
    command_prefix: String,
    /// First error raised by a comparison command; latched per SortCompare.
    error: Option<Error>,
}

static LSORT_OPTIONS: std::sync::LazyLock<Vec<&'static str>> =
    std::sync::LazyLock::new(|| data_words(include_str!("data/lsort_options.txt")));

/// Parse a Tcl double the way Tcl_GetDoubleFromObj does for our purposes:
/// whitespace-trimmed decimal float, signed, with hex integers and
/// Inf/Infinity/NaN accepted.
fn parse_tcl_double(s: &str) -> Option<f64> {
    let t = trim_tcl_space(s);
    let (sign, body) = match t.as_bytes().first() {
        Some(b'+') => (1.0f64, &t[1..]),
        Some(b'-') => (-1.0f64, &t[1..]),
        _ => (1.0f64, t),
    };
    if body.eq_ignore_ascii_case("inf") || body.eq_ignore_ascii_case("infinity") {
        return Some(sign * f64::INFINITY);
    }
    if body.eq_ignore_ascii_case("nan") {
        return Some(f64::NAN);
    }
    // The shared 9.1 grammar: prefixed integers coerce, `_` separators
    // are legal between digits (`lsort -real {1_5 2.5}` sorts 15.0).
    crate::types::bignum::parse_float_str(t)
}

/// One parsed `-index` entry: plain integer, or `end` offset (negative
/// offset means `end-N`; positive would be `end+N`, rejected upstream).
#[derive(Clone, Copy)]
enum IndexSpec {
    Plain(i64),
    End(i64),
}

impl IndexSpec {
    /// TclIndexDecode against `end_value` (= length - 1).
    fn decode(&self, end_value: i64) -> i64 {
        match self {
            IndexSpec::Plain(n) => *n,
            IndexSpec::End(delta) => end_value + delta,
        }
    }
}

/// TclIndexEncode precheck (lsort flavor): syntax errors get the
/// `bad index` message; anything that would select before the start
/// (negative ints, `end+N`) gets the `cannot select` error.
fn validate_index_spec(interp: &mut Interp, s: &str) -> Result<IndexSpec> {
    use crate::value::is_tcl_space;
    let reject = |interp: &mut Interp, s: &str| {
        code_err(
            interp,
            ec::TCL_VALUE_INDEX_OUTOFRANGE,
            format!("index \"{s}\" out of range"),
        )
    };
    let t = trim_tcl_space(s);
    if let Some(n) = tcl_get_int(t) {
        return if n < 0 {
            Err(reject(interp, s))
        } else {
            Ok(IndexSpec::Plain(n))
        };
    }
    if let Some((first, used)) = scan_tcl_int(t) {
        let rest = &t[used..];
        let rb = rest.as_bytes();
        if rb.len() >= 2 && (rb[0] == b'+' || rb[0] == b'-') && !is_tcl_space(rb[1]) {
            if let Some(second) = tcl_get_int(&rest[1..]) {
                let n = if rb[0] == b'+' {
                    first.saturating_add(second)
                } else {
                    first.saturating_sub(second)
                };
                return if n < 0 {
                    Err(reject(interp, s))
                } else {
                    Ok(IndexSpec::Plain(n))
                };
            }
        }
    }
    if let Some(rest) = s.strip_prefix("end") {
        let off = if rest.is_empty() {
            Some(0i64)
        } else if matches!(rest.as_bytes()[0], b'+' | b'-') {
            tcl_get_int(&rest[1..]).map(|v| if rest.as_bytes()[0] == b'-' { -v } else { v })
        } else {
            None
        };
        if let Some(off) = off {
            return if off > 0 {
                Err(reject(interp, s))
            } else {
                Ok(IndexSpec::End(off))
            };
        }
    }
    Err(bad_index(interp, s))
}

/// SelectObjFromSublist: walk `-index` specs through nested sublists.
fn select_from_sublist(interp: &mut Interp, obj: &Value, specs: &[IndexSpec]) -> Result<Value> {
    let mut cur = obj.clone();
    for spec in specs {
        let elems = strict_list(interp, &cur)?;
        let idx = spec.decode(elems.len() as i64 - 1);
        if idx < 0 {
            let off = match spec {
                IndexSpec::End(o) => -*o,
                IndexSpec::Plain(_) => 0,
            };
            bail_code!(
                interp,
                ec::TCL_OPERATION_LSORT_INDEXFAILED,
                "element end-{off} missing from sublist \"{}\"",
                cur.as_str()
            );
        }
        if idx as usize >= elems.len() {
            bail_code!(
                interp,
                ec::TCL_OPERATION_LSORT_INDEXFAILED,
                "element {idx} missing from sublist \"{}\"",
                cur.as_str()
            );
        }
        cur = elems[idx as usize].clone();
    }
    Ok(cur)
}

/// TclUtfCasecmp: codepoint-by-codepoint on lowercased characters.
fn utf_casecmp(a: &str, b: &str) -> i64 {
    let mut ia = a.chars().map(|c| c.to_lowercase().next().unwrap_or(c));
    let mut ib = b.chars().map(|c| c.to_lowercase().next().unwrap_or(c));
    loop {
        match (ia.next(), ib.next()) {
            (None, None) => return 0,
            (None, Some(_)) => return -1,
            (Some(_), None) => return 1,
            (Some(x), Some(y)) if x != y => return x as i64 - y as i64,
            _ => {}
        }
    }
}

/// Decode one UTF-8 scalar at `i`; on malformed input fall back to a single
/// byte (TclUtfToUniChar tolerates and replaces).
fn next_char(b: &[u8], i: usize) -> (char, usize) {
    let max = (i + 4).min(b.len());
    (1..=max - i)
        .rev()
        .find_map(|n| {
            std::str::from_utf8(&b[i..i + n])
                .ok()
                .and_then(|s| s.chars().next())
        })
        .map_or(('\u{FFFD}', i + 1), |c| (c, i + c.len_utf8()))
}

/// DictionaryCompare, ported line-for-line from tclCmdIL.c: embedded digit
/// runs compare numerically (leading zeros as a secondary tiebreak), letters
/// compare lowercased, with uppercase-before-lowercase as another secondary
/// tiebreak.
fn dict_compare(l: &str, r: &str) -> i64 {
    let (lb, rb) = (l.as_bytes(), r.as_bytes());
    let at = |b: &[u8], i: usize| -> u8 { *b.get(i).unwrap_or(&0) };
    let is_d = |b: &[u8], i: usize| -> bool { at(b, i).is_ascii_digit() };
    let mut li = 0usize;
    let mut ri = 0usize;
    let mut secondary: i64 = 0;

    'outer: loop {
        if is_d(rb, ri) && is_d(lb, li) {
            // Both strings sit on a digit run: skip leading zeros (counting
            // them as a secondary difference), then compare the runs by
            // length and digits without converting to integers.
            let mut zeros: i64 = 0;
            while at(rb, ri) == b'0' && is_d(rb, ri + 1) {
                ri += 1;
                zeros -= 1;
            }
            while at(lb, li) == b'0' && is_d(lb, li + 1) {
                li += 1;
                zeros += 1;
            }
            if secondary == 0 {
                secondary = zeros;
            }

            let mut diff: i64 = 0;
            loop {
                if diff == 0 {
                    diff = at(lb, li) as i64 - at(rb, ri) as i64;
                }
                ri += 1;
                li += 1;
                if !is_d(rb, ri) {
                    if is_d(lb, li) {
                        return 1;
                    }
                    if diff != 0 {
                        return diff;
                    }
                    break; // equal numbers: resume the outer scan
                } else if !is_d(lb, li) {
                    return -1;
                }
            }
            continue 'outer;
        }

        if li < lb.len() && ri < rb.len() {
            let (cl, nl) = next_char(lb, li);
            let (cr, nr) = next_char(rb, ri);
            li = nl;
            ri = nr;
            let ll = cl.to_lowercase().next().unwrap_or(cl);
            let rl = cr.to_lowercase().next().unwrap_or(cr);
            let diff = ll as i64 - rl as i64;
            if diff != 0 {
                return diff;
            }
            if secondary == 0 {
                if cl.is_uppercase() && cr.is_lowercase() {
                    secondary = -1;
                } else if cr.is_uppercase() && cl.is_lowercase() {
                    secondary = 1;
                }
            }
        } else {
            // At least one string is exhausted: byte compare at the NULs.
            let diff = at(lb, li) as i64 - at(rb, ri) as i64;
            if diff != 0 {
                return diff;
            }
            // Both sit on a NUL (real or pad): the longer string sorts
            // last (`a` precedes `a\0a`, cmdIL-4.37).
            return match (lb.len() - li).cmp(&(rb.len() - ri)) {
                std::cmp::Ordering::Less => -1,
                std::cmp::Ordering::Equal => secondary,
                std::cmp::Ordering::Greater => 1,
            };
        }
    }
}

/// SortCompare: undirected comparison happens per mode, the direction is
/// applied at the end (exactly like the C, including -decreasing negating
/// command results).
fn sort_compare(
    arena: &[SortElement],
    a: usize,
    b: usize,
    st: &mut SortState,
    interp: &mut Interp,
) -> i64 {
    let order: i64 = match st.mode {
        SortMode::Ascii => arena[a].key.as_str().cmp(arena[b].key.as_str()) as i64,
        SortMode::AsciiNc => utf_casecmp(arena[a].key.as_str(), arena[b].key.as_str()),
        SortMode::Dictionary => dict_compare(arena[a].key.as_str(), arena[b].key.as_str()),
        SortMode::Integer => {
            let (x, y) = (arena[a].key.as_wide(), arena[b].key.as_wide());
            (x >= y) as i64 - (x <= y) as i64
        }
        SortMode::Real => {
            let (x, y) = (arena[a].key.as_real(), arena[b].key.as_real());
            (x >= y) as i64 - (x <= y) as i64
        }
        SortMode::Command => {
            if st.error.is_some() {
                // Preserve the first comparison error; skip further compares.
                return 0;
            }
            let script = format!(
                "{} {} {}",
                st.command_prefix,
                crate::value::tcl_quote(arena[a].key.as_obj().as_str()),
                crate::value::tcl_quote(arena[b].key.as_obj().as_str()),
            );
            // 非 yieldable 语境（coroutine-7.4，tclsh 的 C 栈忙律）：
            // 比较器没有挂起续体——yield 在此报 cannot yield（普通错误
            // 可被比较器体 catch），挂起穿越会丢排序状态。
            interp.coro.c_stack_busy += 1;
            let cmp_r = interp.eval(&script);
            interp.coro.c_stack_busy -= 1;
            match cmp_r {
                Ok(v) => match v.as_int() {
                    Some(n) => n,
                    None => {
                        set_error_code(interp, ec::TCL_OPERATION_LSORT_COMPARISONFAILED);
                        st.error = Some(tcl_err("-compare command returned non-integer result"));
                        return 0;
                    }
                },
                Err(e) => {
                    if interp.err_is_error(&e) {
                        interp.err_exit_frame_raw("-compare command");
                    }
                    st.error = Some(e);
                    return 0;
                }
            }
        }
    };
    if st.increasing {
        order
    } else {
        -order
    }
}

/// MergeLists, ported from tclCmdIL.c: on `cmp > 0` the right run supplies
/// the next element; with -unique an equality drops the LEFT element (so the
/// later-seen survivor wins, per Tcl's merge order).
fn merge_lists(
    arena: &mut [SortElement],
    left: Option<usize>,
    right: Option<usize>,
    st: &mut SortState,
    interp: &mut Interp,
) -> Option<usize> {
    if left.is_none() || right.is_none() {
        return left.or(right);
    }
    let (mut l, mut r) = (left, right);
    let unique = st.unique;
    let take_right = move |cmp: i64| if unique { cmp >= 0 } else { cmp > 0 };
    let cmp = sort_compare(arena, l.unwrap(), r.unwrap(), st, interp);
    let mut tail;
    if take_right(cmp) {
        if unique && cmp == 0 {
            l = arena[l.unwrap()].next;
        }
        tail = r.unwrap();
        r = arena[tail].next;
    } else {
        tail = l.unwrap();
        l = arena[tail].next;
    }
    let head = Some(tail);
    while l.is_some() && r.is_some() {
        let cmp = sort_compare(arena, l.unwrap(), r.unwrap(), st, interp);
        if take_right(cmp) {
            if unique && cmp == 0 {
                l = arena[l.unwrap()].next;
            }
            arena[tail].next = r;
            tail = r.unwrap();
            r = arena[tail].next;
        } else {
            arena[tail].next = l;
            tail = l.unwrap();
            l = arena[tail].next;
        }
    }
    arena[tail].next = if l.is_some() { l } else { r };
    head
}

pub fn cmd_lsort(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        set_error_code(interp, ec::TCL_WRONGARGS);
        bail_tcl!("wrong # args: should be \"lsort ?-option value ...? list\"");
    }

    let mut mode = SortMode::Ascii;
    let mut decreasing = false;
    let mut unique = false;
    let mut nocase = false;
    let mut indices = false;
    let mut command_value: Option<Value> = None;
    let mut index_specs: Vec<IndexSpec> = Vec::new();
    let mut group_size: i64 = 1;
    let mut group = false;

    // Option loop covers args[1..len-1]; the final argument is always the
    // list. Every option must be recognized — abbreviations included, but
    // there is no `--` terminator in Tcl 8.6's lsort.
    let limit = args.len() - 2;
    let mut i = 1;
    macro_rules! opt_value {
        ($msg:expr) => {{
            i = opt_arg(interp, i, limit, $msg)?;
            &args[i]
        }};
    }
    while i < args.len() - 1 {
        let name = args[i].as_str();
        let opt = match lookup_prefix(LSORT_OPTIONS.as_slice(), name) {
            (Some(one), _) => one,
            (None, ambiguous) => {
                let kind = if ambiguous {
                    "ambiguous option"
                } else {
                    "bad option"
                };
                let list = must_be(LSORT_OPTIONS.iter().copied());
                let msg = format!("{kind} \"{name}\": {list}");
                return Err(code_err(interp, &ec::lookup_index_option(&name), msg));
            }
        };
        match opt {
            "-ascii" => mode = SortMode::Ascii,
            "-command" => {
                let v = opt_value!("\"-command\" option must be followed by comparison command");
                mode = SortMode::Command;
                command_value = Some(v.clone());
            }
            "-decreasing" => decreasing = true,
            "-dictionary" => mode = SortMode::Dictionary,
            "-increasing" => decreasing = false,
            "-index" => {
                let v = opt_value!("\"-index\" option must be followed by list index");
                index_specs = parse_index_list(interp, v)?;
            }
            "-indices" => indices = true,
            "-integer" => mode = SortMode::Integer,
            "-nocase" => nocase = true,
            "-real" => mode = SortMode::Real,
            "-stride" => {
                let v = opt_value!("\"-stride\" option must be followed by stride length");
                group_size =
                    parse_stride(interp, v.as_str(), 2, ec::TCL_OPERATION_LSORT_BADSTRIDE)?;
                group = true;
            }
            "-unique" => unique = true,
            _ => unreachable!("option resolved above"),
        }
        i += 1;
    }

    if nocase && mode == SortMode::Ascii {
        mode = SortMode::AsciiNc;
    }

    // -command words, quoted for eval (the C flattens the command list and
    // reserves two slots for the comparison arguments).
    let command_prefix = match &command_value {
        Some(v) => strict_list(interp, v)?
            .iter()
            .map(|w| crate::value::tcl_quote(w.as_str()))
            .collect::<Vec<_>>()
            .join(" "),
        None => String::new(),
    };

    // Streaming fast path: a numeric arithmetic series is already sorted
    // under -integer/-real; return it (or its reverse) without touching
    // every element.  Only the option shapes whose order equals the
    // sequence order are eligible; -ascii/-dictionary/-index/-stride/
    // -command still need the general sort.
    if let Some(s) = args[args.len() - 1]
        .series()
        .filter(|_| !group && index_specs.is_empty() && command_value.is_none())
        .filter(|_| matches!(mode, SortMode::Integer | SortMode::Real))
    {
        if s.len <= 0 {
            return Ok(Value::from_list(&[]));
        }
        let (asc, constant) = if s.is_double {
            (s.dstep >= 0.0, s.dstep == 0.0)
        } else {
            (s.step >= 0, s.step == 0)
        };
        let already = asc == !decreasing;
        if unique && constant {
            return Ok(if indices {
                Value::from_int(0)
            } else {
                s.element(0)
            });
        }
        if indices {
            if s.len <= super::list::SERIES_EAGER_MAX {
                let out: Vec<Value> = (0..s.len)
                    .map(|i| Value::from_int(if already { i } else { s.len - 1 - i }))
                    .collect();
                return Ok(Value::from_list(&out));
            }
            return Ok(Value::from_series(crate::value::SeriesRep {
                is_double: false,
                start: if already { 0 } else { s.len - 1 },
                step: if already { 1 } else { -1 },
                dstart: 0.0,
                dstep: 1.0,
                len: s.len,
                precision: 0,
            }));
        }
        return Ok(if already {
            args[args.len() - 1].clone()
        } else {
            Value::from_series(s.reverse())
        });
    }

    let list = strict_list(interp, &args[args.len() - 1])?;
    if list.is_empty() {
        return Ok(Value::from_list(&[]));
    }

    // -stride sanity: the list must decompose into whole groups.
    if group && list.len() as i64 % group_size != 0 {
        set_error_code(interp, ec::TCL_OPERATION_LSORT_BADSTRIDE);
        return Err(tcl_err("list size must be a multiple of the stride length"));
    }
    let effective_len = if group {
        list.len() / group_size as usize
    } else {
        list.len()
    };

    // With -stride, the leading -index value selects the in-group offset to
    // sort by; the rest index within each element.
    let mut group_offset: i64 = 0;
    let index_specs: &[IndexSpec] = if group && !index_specs.is_empty() {
        group_offset = index_specs[0].decode(group_size - 1);
        if group_offset < 0 || group_offset >= group_size {
            set_error_code(interp, ec::TCL_OPERATION_LSORT_BADINDEX);
            bail_tcl!(
                "when used with \"-stride\", the leading \"-index\" value must be within the group"
            );
        }
        &index_specs[1..]
    } else {
        &index_specs[..]
    };

    let mut st = SortState {
        mode,
        increasing: !decreasing,
        unique,
        command_prefix,
        error: None,
    };

    // Build one SortElement per logical element, merging as we go: after the
    // loop, sublists[j] holds a sorted run of 2**j elements.
    let mut arena: Vec<SortElement> = Vec::new();
    if arena.try_reserve_exact(effective_len).is_err() {
        set_error_code(interp, ec::TCL_MEMORY);
        bail_tcl!(
            "no enough memory to proccess sort of {} items",
            effective_len
        );
    }
    let mut sublists: [Option<usize>; NUM_LISTS] = [None; NUM_LISTS];

    for i in 0..effective_len {
        let idx = (group_size * i as i64 + group_offset) as usize;
        let key_obj: Value = if index_specs.is_empty() {
            list[idx].clone()
        } else {
            select_from_sublist(interp, &list[idx], &index_specs)?
        };

        let key = match mode {
            SortMode::Ascii | SortMode::AsciiNc | SortMode::Dictionary => {
                Key::Str(key_obj.as_str().to_string())
            }
            SortMode::Integer => Key::Wide(
                tcl_get_int(key_obj.as_str())
                    .ok_or_else(|| value_number_err(interp, "integer", key_obj.as_str()))?,
            ),
            SortMode::Real => Key::Real(parse_tcl_double(key_obj.as_str()).ok_or_else(|| {
                value_number_err(interp, "floating-point number", key_obj.as_str())
            })?),
            SortMode::Command => Key::Obj(key_obj),
        };

        let payload = if indices || group {
            Payload::Index(idx as i64)
        } else {
            Payload::Obj(list[idx].clone())
        };

        arena.push(SortElement {
            key,
            payload,
            next: None,
        });
        let mut cur = arena.len() - 1;
        let mut j = 0;
        while j < NUM_LISTS && sublists[j].is_some() {
            let left = sublists[j];
            sublists[j] = None;
            cur = merge_lists(&mut arena, left, Some(cur), &mut st, interp)
                .expect("merge of two non-empty runs");
            j += 1;
        }
        if j >= NUM_LISTS {
            j = NUM_LISTS - 1;
        }
        sublists[j] = Some(cur);
    }

    // Merge all remaining runs.
    let mut head = sublists[0];
    for &sl in sublists[1..].iter() {
        head = merge_lists(&mut arena, sl, head, &mut st, interp);
    }
    if let Some(e) = st.error.take() {
        return Err(e);
    }

    // Rebuild the result: plain elements, original indices, or stride groups.
    let mut out: Vec<Value> = Vec::new();
    let mut cur = head;
    while let Some(ci) = cur {
        let e = &arena[ci];
        match &e.payload {
            Payload::Index(base) if group => {
                for j in 0..group_size {
                    let k = base + j - group_offset;
                    out.push(if indices {
                        Value::from_int(k)
                    } else {
                        list[k as usize].clone()
                    });
                }
            }
            Payload::Index(base) => out.push(Value::from_int(*base)),
            Payload::Obj(v) => out.push(v.clone()),
        }
        cur = e.next;
    }
    Ok(Value::from_list(&out))
}

#[cfg(test)]
mod tests {
    use crate::interp::commands::list::test_helpers::{
        check_ev_lines, contains_err, eq_fresh, eq_test, eq_tests, err_contains_tests,
        err_starts_tests, starts_err,
    };
    use crate::interp::Interp;

    include!("data/list_sort_test_cases.txt");

    #[test]
    fn test_lsort_series_stream_fast_path() {
        let mut i = Interp::new();
        check_ev_lines(&mut i, include_str!("data/list_sort_series_cases.txt"));
    }
}
