//! String commands: string subcommands.

use crate::error::{Error, Result};
use crate::interp::commands::list::{bad_index, parse_tcl_index, parse_tcl_index_end};
use crate::interp::error_code as ec;
use crate::interp::unicode;
use crate::interp::{glob_match, Interp};
use crate::value::{char_len_of, count_continuations, Value, INLINE_STR_MAX};

/// tclsh's `string` ensemble in canonical order (used verbatim in the
/// unknown-subcommand message). `byterange` is an rtcl extension and is
/// matched exactly only, so it never shows up in that message.
const STRING_SUBCMDS: &[&str] = &[
    "cat",
    "compare",
    "equal",
    "first",
    "index",
    "insert",
    "is",
    "last",
    "length",
    "map",
    "match",
    "range",
    "repeat",
    "replace",
    "reverse",
    "tolower",
    "totitle",
    "toupper",
    "trim",
    "trimleft",
    "trimright",
    "wordend",
    "wordstart",
];
// 可分发但不入 oracle 的 "must be ..." 消息面（byterange 同）。9.1 已
// 移除 bytelength（oracle 实测 byt/bytelength 一律 unknown subcommand）
// ——rtcl 的 8.6 兼容面随之删除。
const STRING_EXTRA_SUBCMDS: &[&str] = &["byterange"];

/// `string trim/trimleft/trimright` 的默认字符集——tclCmdMZ.c
/// `tclDefaultTrimSet` 逐字符钉形（9.1：ASCII 五项 + NUL + U+0085/
/// U+00A0 + Unicode 空白系 U+1680/U+180E/U+2000-200B/U+2028/U+2029/
/// U+202F/U+205F/U+2060/U+3000/U+FEFF；不含 U+1361——8.6 的
/// ETHIOPIC wordspace 已出表）。
const DEFAULT_TRIM_SET: &str = "\t\n\u{0b}\u{0c}\r \u{0}\u{85}\u{a0}\u{1680}\u{180e}\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200a}\u{200b}\u{2028}\u{2029}\u{202f}\u{205f}\u{2060}\u{3000}\u{feff}";

/// Resolve a (possibly abbreviated) `string` subcommand the way
/// Tcl_GetIndexFromObj does: exact match wins, a unique prefix resolves,
/// anything else is "unknown or ambiguous".
fn resolve_string_subcmd(raw: &str) -> Result<&'static str> {
    if let Some(exact) = STRING_EXTRA_SUBCMDS
        .iter()
        .chain(STRING_SUBCMDS.iter())
        .find(|s| **s == raw)
    {
        return Ok(exact);
    }
    let mut hit = None;
    for &cand in STRING_SUBCMDS {
        if cand.starts_with(raw) {
            if hit.is_some() {
                hit = None;
                break;
            }
            hit = Some(cand);
        }
    }
    match hit {
        Some(one) => Ok(one),
        None => {
            let list = STRING_SUBCMDS
                .join(", ")
                .replacen(", wordstart", ", or wordstart", 1);
            Err(Error::Msg(format!(
                "unknown or ambiguous subcommand \"{}\": must be {}",
                raw, list
            )))
        }
    }
}

/// tclsh's `string is` class names, in the exact order used by its
/// "must be ..." message (which is not alphabetical).
const STRING_IS_CLASSES: &[&str] = &[
    "alnum",
    "alpha",
    "ascii",
    "control",
    "boolean",
    "dict",
    "digit",
    "double",
    "entier",
    "false",
    "graph",
    "integer",
    "list",
    "lower",
    "print",
    "punct",
    "space",
    "true",
    "upper",
    "wideinteger",
    "wordchar",
    "xdigit",
];
/// char 级类别（逐字符判定的子集）——仅这些把主体转成 string 型
///（pin11 oracle 钉形：alpha/ascii/xdigit 主体 string 1；
/// integer/double/boolean/entier/wideinteger/list/dict 走数值/结构
/// 解析，主体保持原 rep）。
const STRING_IS_CHAR_CLASSES: &[&str] = &[
    "alnum", "alpha", "ascii", "control", "digit", "graph", "lower", "print", "punct", "space",
    "upper", "wordchar", "xdigit",
];

fn string_is_class_list() -> String {
    STRING_IS_CLASSES
        .join(", ")
        .replacen(", xdigit", ", or xdigit", 1)
}

fn resolve_is_class(interp: &mut Interp, raw: &str) -> Result<&'static str> {
    if let Some(exact) = STRING_IS_CLASSES.iter().find(|s| **s == raw) {
        return Ok(exact);
    }
    let mut hit = None;
    let mut ambiguous = false;
    for &cand in STRING_IS_CLASSES {
        if cand.starts_with(raw) {
            if hit.is_some() {
                ambiguous = true;
                break;
            }
            hit = Some(cand);
        }
    }
    if !ambiguous {
        if let Some(one) = hit {
            return Ok(one);
        }
    }
    let kind = if hit.is_some() { "ambiguous" } else { "bad" };
    super::list::set_error_code(
        interp,
        &ec::lookup_index_class(&crate::value::tcl_quote(raw)),
    );
    Err(Error::Msg(format!(
        "{} class \"{}\": must be {}",
        kind,
        raw,
        string_is_class_list()
    )))
}

/// Evaluate `string is class` over a non-empty/empty string. Returns the
/// boolean result plus (on false) the `-failindex` value.
fn string_is_eval(class: &str, s: &str, strict: bool) -> (bool, Option<usize>) {
    if s.is_empty() {
        // Empty strings satisfy every class unless -strict is given; the
        // list and dict classes are exempt (tclCmdMZ.c:1877 的 list 注释
        // "empty strings are always well-formed lists"；dict 的
        // DictObjSize("") 在 case 内部直接成立——strict 无关，9.1 钉形
        // `string is dict -strict ""` = 1)。
        if strict && class != "list" && class != "dict" {
            return (false, Some(0));
        }
        return (true, None);
    }
    let chars: Vec<char> = s.chars().collect();
    let char_class = |f: fn(char) -> bool| match chars.iter().position(|c| !f(*c)) {
        Some(i) => (false, Some(i)),
        None => (true, None),
    };
    match class {
        "alnum" => char_class(unicode::is_alnum),
        "alpha" => char_class(unicode::is_alpha),
        "ascii" => char_class(|c| c.is_ascii()),
        "control" => char_class(unicode::is_control),
        // tclsh 8.6 的 `string is digit` = 手工滞后的 Nd 旧表（devanagari
        // ९ = 1 而 mathematical 𝟘 U+1D7D8 / Adlam = 0——probe6 钉形）；
        // 完整 Nd 保留给 \d/[[:digit:]] 的 regexp 面（re:digit 行）。
        "digit" => char_class(unicode::is_digit),
        "graph" => char_class(unicode::is_graph),
        // tclsh 8.6 分类 = 类别表本身（Lu/Ll），不是 Rust 的
        // Other_Lowercase 扩集（modifier letter ˡ U+02E1 tclsh = 0，
        // probe4 钉形）。
        "lower" => char_class(unicode::is_ll),
        "print" => char_class(unicode::is_print),
        "punct" => char_class(unicode::is_punct),
        "space" => char_class(unicode::is_space),
        "upper" => char_class(unicode::is_lu),
        "wordchar" => char_class(unicode::is_word),
        "xdigit" => char_class(|c| c.is_ascii_hexdigit()),
        "boolean" => match tcl_boolean_value(s) {
            Some(_) => (true, None),
            None => (false, Some(0)),
        },
        "false" => match tcl_boolean_value(s) {
            Some(false) => (true, None),
            _ => (false, Some(0)),
        },
        "true" => match tcl_boolean_value(s) {
            Some(true) => (true, None),
            _ => (false, Some(0)),
        },
        // 9.1 重钉（digits91 批，oracle 实测）：`string is integer`
        // 接受任意宽度整数（bignum 含——Tcl 9 的 integer 类不再是 8.6
        // 的 32 位口径）；`wideinteger` 是带符号 64 位界
        //（-2^63..2^63-1，-9223372036854775808 合法）；`entier` 无界。
        "integer" => match scan_tcl_integer(s) {
            Ok(_) => (true, None),
            Err(pos) => (false, Some(pos)),
        },
        "wideinteger" => match scan_tcl_integer(s) {
            Ok((_, neg, mag)) if signed_i64_fits(neg, mag) => (true, None),
            Ok(_) => (false, Some(usize::MAX)),
            Err(pos) => (false, Some(pos)),
        },
        "entier" => match scan_tcl_integer(s) {
            Ok(_) => (true, None),
            Err(pos) => (false, Some(pos)),
        },
        "double" => match scan_tcl_double(s) {
            Ok(()) => (true, None),
            Err(pos) => (false, Some(pos)),
        },
        // STR_IS_LIST（tclCmdMZ.c:1877-1927 源钉）：TclListObjLength 试
        // 解析失败后逐元素 TclFindElement 步进定位首败元素，failat =
        // 前缀的**字符**数（前导空白跳过；Tcl_GetCharLength——
        // \uABCD 算 1 字符）。步进与 dict 类共用
        // list_first_element_fail_offset 单源。
        "list" => match Value::from_str(s).as_list() {
            Some(_) => (true, None),
            None => (
                false,
                Some(crate::value::list_first_element_fail_offset(s, false).unwrap_or(usize::MAX)),
            ),
        },
        // STR_IS_DICT（tclCmdMZ.c:1700-1747 源钉）：Tcl_DictObjSize 试
        // 解析（错误吞掉——ResetResult，不传播）；步进走通而元素数奇
        // → failat 恒 -1（:1720 初始化不动）；元素解析失败 → failindex
        // = 元素起点偏移（:1737 前导空白再跳——TclFindElement 步进）。
        "dict" => match Value::from_str(s).as_list_strict() {
            Ok(elems) if elems.len() % 2 != 0 => (false, Some(usize::MAX)),
            Ok(_) => (true, None),
            Err(_) => (
                false,
                Some(crate::value::list_first_element_fail_offset(s, true).unwrap_or(usize::MAX)),
            ),
        },
        _ => (false, Some(0)),
    }
}

/// Signed i64 fit: -2^63 through 2^63-1 (`-9223372036854775808` is
/// legal, `9223372036854775808` is not — oracle pins).
fn signed_i64_fits(neg: bool, mag: u128) -> bool {
    if neg {
        mag <= (i64::MAX as u128) + 1
    } else {
        mag <= i64::MAX as u128
    }
}

/// Scan Tcl integer syntax (9.1 grammar — decimal leading zeros, `0d`
/// prefixes, `_` separators; legacy octal gone). Returns (has_digits,
/// magnitude) where overflow of the magnitude accumulator saturates
/// (callers compare against their class bound). Err carries the
/// `-failindex` character position: the acceptPoint of the 9.1 scanner
/// (`12_` blames the `2`, `42x` the `x`, `1_x`/`_1` fail at 0).
fn scan_tcl_integer(s: &str) -> std::result::Result<(bool, bool, u128), usize> {
    // Everything before a scan's stop point is ASCII, so byte and char
    // positions agree. Returns (has_digits, negative, magnitude).
    let char_at = |byte: usize| s[..byte].chars().count();
    let Some(scan) = crate::types::bignum::scan_number(s, true) else {
        return Err(0);
    };
    if !scan.full {
        return Err(char_at(scan.stop));
    }
    let crate::types::bignum::NumPayload::Int { radix, .. } = scan.payload else {
        return Err(char_at(scan.stop));
    };
    let digits = scan.int_digits(s);
    if digits.is_empty() || digits.bytes().all(|b| b == b'_') {
        // Prefix without digits (`0x`, `0d`): tclsh blames the prefix
        // character.
        return Err(char_at(scan.stop));
    }
    let mut mag: u128 = 0;
    let mut overflow = false;
    for &c in digits.as_bytes() {
        if c == b'_' {
            continue;
        }
        let d = crate::types::bignum::digit_value(c) as u128;
        match mag
            .checked_mul(radix as u128)
            .and_then(|m| m.checked_add(d))
        {
            Some(v) => mag = v,
            None => overflow = true,
        }
    }
    if overflow {
        // Saturated: callers treat this as out of range (-1 failindex).
        return Ok((true, scan.neg, u128::MAX));
    }
    Ok((true, scan.neg, mag))
}

/// Scan Tcl double syntax (9.1 grammar): Inf/NaN, any Tcl integer form,
/// or decimal floating point with optional exponent; `_` separators
/// legal between digits. Range overflow is accepted.
fn scan_tcl_double(s: &str) -> std::result::Result<(), usize> {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    let mut j = i;
    if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
        j += 1;
    }
    let mut k = b.len();
    while k > j && b[k - 1].is_ascii_whitespace() {
        k -= 1;
    }
    let rest = &b[j..k];
    if rest.eq_ignore_ascii_case(b"inf")
        || rest.eq_ignore_ascii_case(b"infinity")
        || rest.eq_ignore_ascii_case(b"nan")
    {
        return Ok(());
    }
    let Some(scan) = crate::types::bignum::scan_number(s, false) else {
        return Err(0);
    };
    if !scan.full {
        return Err(s[..scan.stop].chars().count());
    }
    Ok(())
}

/// (minimum, maximum, usage suffix) per subcommand, matching tclsh's own
/// arity messages. `cat` accepts zero strings (min 2); compare/equal/is
/// `string map`: one pass over `input`; at each position the first source
/// that matches there wins (tclsh: the order of the map), otherwise one
/// character is copied.  Byte-wise — a UTF-8 sequence only ever starts
/// with a byte no other sequence contains, so no match can split one.
fn string_map(input: &str, sources: &[&str], targets: &[&str]) -> String {
    // Single-byte mapping (the common `string map {_ -} s` shape) delegates
    // to the memchr-accelerated std replacement path.
    if sources.len() == 1 && sources[0].len() == 1 {
        return input.replace(sources[0], targets[0]);
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(bytes.len());
    // The untranslated run that ends at `i`.
    let mut start = 0;
    let mut i = 0;
    // The bytes a source can start with: at any other byte there is no
    // looking at the sources at all.
    let mut firsts = [false; 256];
    for from in sources.iter().filter(|from| !from.is_empty()) {
        firsts[from.as_bytes()[0] as usize] = true;
    }
    while i < bytes.len() {
        let rest = &bytes[i..];
        let hit = if firsts[bytes[i] as usize] {
            sources.iter().zip(targets).find_map(|(from, to)| {
                (!from.is_empty() && rest.starts_with(from.as_bytes())).then_some((from.len(), *to))
            })
        } else {
            None
        };
        match hit {
            Some((len, to)) => {
                out.push_str(&input[start..i]);
                out.push_str(to);
                i += len;
                start = i;
            }
            None => i += utf8_char_len(bytes[i]),
        }
    }
    out.push_str(&input[start..]);
    out
}

/// The number of bytes of the UTF-8 character that starts with `lead`.
fn utf8_char_len(lead: u8) -> usize {
    match lead {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        _ => 4,
    }
}

/// A character's lowercase as tclsh compares it: the simple (one for one)
/// mapping.  Rust's is the full one, which differs for the characters
/// whose lowercase is several characters long — of those only LATIN
/// CAPITAL LETTER I WITH DOT ABOVE has a simple mapping of its own.
fn lower_char(c: char) -> char {
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(one), None) => one,
        _ if c == '\u{0130}' => 'i',
        _ => c,
    }
}

/// `string map -nocase`: the same pass over lowercased characters; what is
/// copied out comes from the original.
fn string_map_nocase(input: &str, sources: &[&str], targets: &[&str]) -> String {
    let chars: Vec<char> = input.chars().collect();
    let lowered: Vec<char> = chars.iter().map(|c| lower_char(*c)).collect();
    let sources: Vec<Vec<char>> = sources
        .iter()
        .map(|from| from.chars().map(lower_char).collect())
        .collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        let rest = &lowered[i..];
        let hit = sources.iter().zip(targets).find_map(|(from, to)| {
            (!from.is_empty() && rest.starts_with(from.as_slice())).then_some((from.len(), *to))
        });
        match hit {
            Some((len, to)) => {
                out.push_str(to);
                i += len;
            }
            None => {
                out.push(chars[i]);
                i += 1;
            }
        }
    }
    out
}

/// parse trailing words as options, so they have no maximum here.
fn string_subcmd_usage(sub: &str) -> Option<(usize, Option<usize>, &'static str)> {
    Some(match sub {
        "cat" => (2, None, "?string ...?"),
        "length" | "reverse" => (3, Some(3), "string"),
        "compare" | "equal" => (4, None, "?-nocase? ?-length int? string1 string2"),
        "first" => (4, Some(5), "needleString haystackString ?startIndex?"),
        // oracle 钉形：last 的尾参名 = lastIndex（非 startIndex）
        "last" => (4, Some(5), "needleString haystackString ?lastIndex?"),
        // 9.1 TIP 586 新面
        "insert" => (5, Some(5), "string index insertString"),
        "index" => (4, Some(4), "string charIndex"),
        // tclCmdMZ.c StringIsCmd: objc (ensemble word trimmed) in 3..=6
        // ⇒ four to seven words as invoked.
        "is" => (4, Some(7), "class ?-strict? ?-failindex var? str"),
        "map" => (4, Some(5), "?-nocase? charMap string"),
        "match" => (4, Some(6), "?-nocase? pattern string"),
        "range" => (5, Some(5), "string first last"),
        "repeat" => (4, Some(4), "string count"),
        "replace" => (5, Some(6), "string first last ?string?"),
        "tolower" | "totitle" | "toupper" => (3, Some(5), "string ?first? ?last?"),
        "trim" | "trimleft" | "trimright" => (3, Some(4), "string ?chars?"),
        "wordend" | "wordstart" => (4, Some(4), "string index"),
        "byterange" => (5, Some(5), "string first last"),
        _ => return None,
    })
}

pub fn cmd_string(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(Error::wrong_args_with_usage(
            "string",
            2,
            args.len(),
            "subcommand ?arg ...?",
        ));
    }

    let subcmd = resolve_string_subcmd(args[1].as_str())?;
    if let Some((min, max, usage)) = string_subcmd_usage(subcmd) {
        if args.len() < min || max.is_some_and(|m| args.len() > m) {
            // D1 argv 契约（2026-12-06）：头 = 平面形「string <sub>」；
            // split 形（::tcl::string::<sub>）的头由 ns_split 转发器的
            // EnsRewrite 统一还原为调用名（原 ends_with 判别式退役——
            // 集中化后字面位点同步生效，见本文件各字面头位点）。
            return Err(Error::wrong_args_with_usage(
                format!("string {}", subcmd),
                min,
                args.len(),
                usage,
            ));
        }
    }
    // Execution traces on a member (`trace add execution
    // ::tcl::string::equal …`) require the member to be a real dispatch:
    // tclsh's `string` is an ensemble and the subcommand invocation is a
    // command of its own (trace-39.1).  Only the family form re-routes;
    // the split-form entry (args[0] = `::tcl::string::<sub>`) is already
    // the traced dispatch.
    let invoked_leaf = args[0].as_str().rsplit("::").next().unwrap_or("");
    if invoked_leaf == "string" && !interp.trace.exec_traces.is_empty() {
        let member = format!("::tcl::string::{}", subcmd);
        let member_bare = member.trim_start_matches("::");
        let traced_member = interp.trace.exec_traces.contains_key(&member)
            || interp.trace.exec_traces.contains_key(member_bare);
        if traced_member {
            let mut call: Vec<Value> = Vec::with_capacity(args.len() - 1);
            call.push(Value::from_str(&member));
            call.extend(args[2..].iter().cloned());
            return interp.dispatch_values(&call);
        }
    }
    // lazy-string（§6）：equal/compare/cat 的操作数可能持宿主句柄——主体
    // 串对这三个子命令延迟物化（equal 有免物化快路径；compare 刻意物化，
    // 见 host_string.rs 白名单表；cat 全折叠）。其余子命令照旧即时物化。
    let lazy_subject = matches!(subcmd, "equal" | "compare" | "cat");
    let str_val = if lazy_subject {
        ""
    } else {
        args.get(2).map(|v| v.as_str()).unwrap_or("")
    };
    // rep 纯度面（tclStringObj.c SetStringFromAny 位 + obj->bytes 落地位，
    // string-4.16 机制族，oracle 逐用例钉形 2026-12-13，见
    // judge/probes/string_rep_purity91.tcl）：
    // - char 级子命令把主体转成 string 型（`is` 的主体是**末参**，臂内
    //   自理；`replace` 的结果态依赖主体原态，也在臂内处理）；
    // - 字节级子命令把无字节表示的主体落地（oracle TclGetString 族）。
    match subcmd {
        "index" | "length" | "range" | "wordend" | "wordstart" | "reverse" => {
            if let Some(v) = args.get(2) {
                v.set_string_from_any();
            }
        }
        // first/last：针与主体都转型（firstNeedle/firstHay oracle 钉形），
        // 但都不落地（firstNeedleNoRep/firstHayNoRep = string 0）。
        "first" | "last" => {
            if let Some(v) = args.get(2) {
                v.set_string_from_any();
            }
            if let Some(v) = args.get(3) {
                v.set_string_from_any();
            }
        }
        "compare" | "equal" => {
            // 纯 bytearray × 纯 bytearray：字节比较快径——两侧都不落地
            // （oracle 2026-12-15 钉形 cmp-same/eq-same = no string
            // representation）。混合形（任一侧非纯 bytearray）走串比较
            // ——两侧落地（cmp-mixed = string representation）。
            let both_bytes = args.len() > 3 && args[2].has_bytes_rep() && args[3].has_bytes_rep();
            if !both_bytes {
                if let Some(v) = args.get(2) {
                    v.materialize_str_rep();
                }
                if let Some(v) = args.get(3) {
                    v.materialize_str_rep();
                }
            }
        }
        "trim" | "trimleft" | "trimright" | "toupper" | "tolower" | "totitle" | "split" => {
            if let Some(v) = args.get(2) {
                v.materialize_str_rep();
            }
        }
        _ => {}
    }

    match subcmd {
        // D4：字符长度走 Value 的惰性缓存——命中 O(1)，未命中 SWAR 一次
        // 后落箱；str_val 已在上面 as_str 物化，这里只读计数。
        "length" => Ok(Value::from_int(args[2].char_len() as i64)),
        "tolower" => string_case_range(interp, str_val, args, CaseMode::Lower),
        "toupper" => string_case_range(interp, str_val, args, CaseMode::Upper),
        "totitle" => string_case_range(interp, str_val, args, CaseMode::Title),
        "trim" => {
            let chars = if args.len() > 3 {
                args[3].as_str()
            } else {
                DEFAULT_TRIM_SET
            };
            Ok(substring_view_or_copy(
                &args[2],
                str_val,
                str_val.trim_matches(|c| chars.contains(c)),
            ))
        }
        "trimleft" => {
            let chars = if args.len() > 3 {
                args[3].as_str()
            } else {
                DEFAULT_TRIM_SET
            };
            Ok(substring_view_or_copy(
                &args[2],
                str_val,
                str_val.trim_start_matches(|c| chars.contains(c)),
            ))
        }
        "trimright" => {
            let chars = if args.len() > 3 {
                args[3].as_str()
            } else {
                DEFAULT_TRIM_SET
            };
            Ok(substring_view_or_copy(
                &args[2],
                str_val,
                str_val.trim_end_matches(|c| chars.contains(c)),
            ))
        }
        "range" => {
            if args.len() != 5 {
                return Err(Error::wrong_args("string range", 5, args.len()));
            }
            // D4：字符长度缓存（命中 O(1)）；两端的字节偏移从近的一端数。
            let len = args[2].char_len();
            let start_raw = match parse_tcl_index(args[3].as_str(), len) {
                Some(v) => v,
                None => return Err(bad_index(interp, args[3].as_str())),
            };
            let end_raw = match parse_tcl_index(args[4].as_str(), len) {
                Some(v) => v,
                None => return Err(bad_index(interp, args[4].as_str())),
            };
            // Tcl clamps: start < 0 → 0; end >= len → len-1; empty when
            // the range is backwards or starts past the end.
            let start = start_raw.max(0);
            let end = end_raw.min(len as i64 - 1);
            if start <= end && start < len as i64 {
                let bs = char_byte_offset(str_val, start as usize, len);
                let be = char_byte_offset(str_val, end as usize + 1, len);
                if be - bs <= INLINE_STR_MAX {
                    // ≤16B 结果走既有 string_op_result 形（内联拷贝——
                    // 视图收益面在 >16B 堆载荷；短径保持旧代码形态）。
                    return Ok(string_op_result(&args[2], &str_val[bs..be]));
                }
                // P3 视图：range 结果 = 源串连续字节区间 → 子串视图（父
                // 堆串精确缓冲时零拷贝共享，写时物化）；rep 位镜像
                // string_op_result（string 型 + 源 no-rep 继承，pin7 钉形）。
                let v = args[2].str_view_of(bs, be);
                if args[2].lacks_str_rep() {
                    v.mark_no_str_rep();
                } else {
                    v.mark_string_type();
                }
                Ok(v)
            } else {
                Ok(Value::empty())
            }
        }
        "index" => {
            if args.len() != 4 {
                return Err(Error::wrong_args("string index", 4, args.len()));
            }
            // D4：字符长度缓存后 total 命中 O(1)——end 口径的解析与
            // 非 ASCII 定位（char_byte_offset 从近的一端走）都拿它当
            // 全长基准；ASCII 仍一步到位。
            let index = args[3].as_str();
            let total = args[2].char_len();
            match parse_tcl_index(
                index,
                if super::list::index_is_from_end(index) {
                    total
                } else {
                    0
                },
            ) {
                Some(idx) if idx >= 0 => {
                    let found = if str_val.is_ascii() {
                        str_val.as_bytes().get(idx as usize).map(|b| *b as char)
                    } else if (idx as usize) * 2 <= total {
                        // 前半（含正中）：chars().nth 正向（实测
                        // 0.12ns/字符——与 D4 前同径；手写/char_indices
                        // 边界走慢数倍）。
                        str_val.chars().nth(idx as usize)
                    } else {
                        // 尾端近：从尾倒走定位字符边界再取一个字符
                        // （D4：total 缓存命中，倒走 O(end−idx)）。
                        let off = char_byte_offset(str_val, idx as usize, total);
                        str_val[off..].chars().next()
                    };
                    Ok(found.map_or_else(Value::empty, |c| {
                        // 栈上 UTF-8 直构（char.to_string() 的临时 String
                        // 分配消除——单字符本就走内联拷贝）。
                        let mut buf = [0u8; 4];
                        Value::from_str(c.encode_utf8(&mut buf))
                    }))
                }
                Some(_) => Ok(Value::empty()),
                None => Err(bad_index(interp, index)),
            }
        }
        "equal" => {
            // lazy-string 白名单（§6）：裸形 `string equal s1 s2`（恰 4 词
            // = 无 -nocase/-length）两操作数都持宿主句柄时免物化比较。
            // UTF-8↔UTF-16 对合法标量值双射 → 深层相等安全；池内容恒为
            // 合法标量值（入池孤立代理过滤，见 host_string.rs 契约）。
            if args.len() == 4 {
                if let (Some(a), Some(b)) = (args[2].host_str_handle(), args[3].host_str_handle()) {
                    if let Some(eq) = crate::host_string::with_backing(|bk| bk.equal(a, b)) {
                        return Ok(Value::from_bool(eq));
                    }
                }
            }
            let (nocase, length, v1, v2) = parse_compare_args(interp, args, "equal")?;
            // 空操作数快径（expr-52.1 律，oracle 2026-12-15）：一侧是
            // 空串（免物化判定）时另一侧不落地——eq 判定只依赖空性
            // （-nocase 对空串无影响）。-length 0 把两侧都截成空串
            // （恒相等）——不走快径，交给通用截断路径。
            if length != Some(0) {
                if let (Some(le), Some(re)) = (
                    v1.str_empty_nonmaterializing(),
                    v2.str_empty_nonmaterializing(),
                ) {
                    if le || re {
                        return Ok(Value::from_bool(le == re));
                    }
                }
            }
            let s1 = v1.as_str();
            let s2 = v2.as_str();
            let a = truncate_chars(s1, length);
            let b = truncate_chars(s2, length);
            if nocase {
                let eq = if a.is_ascii() && b.is_ascii() {
                    a.eq_ignore_ascii_case(&b)
                } else {
                    unicode_eq_nocase(&a, &b)
                };
                Ok(Value::from_bool(eq))
            } else {
                Ok(Value::from_bool(a == b))
            }
        }
        "compare" => {
            let (nocase, length, v1, v2) = parse_compare_args(interp, args, "compare")?;
            // 空操作数快径（expr-52.1 律，oracle 2026-12-15）："" 是
            // 字典序全局最小——比较结果由两侧空性决定，另一侧不落地。
            // -length 0 把两侧都截成空串（恒等）——不走快径，交通用
            // 截断路径（equal 同律守卫）。
            if length != Some(0) {
                if let (Some(le), Some(re)) = (
                    v1.str_empty_nonmaterializing(),
                    v2.str_empty_nonmaterializing(),
                ) {
                    if le || re {
                        return Ok(Value::from_int(match (le, re) {
                            (true, true) => 0,
                            (true, false) => -1,
                            _ => 1,
                        }));
                    }
                }
            }
            let s1 = v1.as_str();
            let s2 = v2.as_str();
            let a = truncate_chars(s1, length);
            let b = truncate_chars(s2, length);
            let cmp = if nocase {
                external_str_cmp(&a.to_lowercase(), &b.to_lowercase())
            } else {
                external_str_cmp(&a, &b)
            };
            Ok(Value::from_int(match cmp {
                std::cmp::Ordering::Less => -1,
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => 1,
            }))
        }
        "match" => {
            // tclsh 8.6.17 实测（三形状钉死）：位置词必须 2 或 3 个；
            // 只有 3 个位置词时首词才是选项（Tcl C：
            // `length > 1 && strncmp(word, "-nocase", length) == 0`，
            // 大小写敏感、唯一前缀 -n/-noc/-nocas 可）。
            // 2 个位置词时首词即使写成 -nocase/-x 也按 pattern 处理
            // （`string match -* $opt` 合法，ui.tcl 依赖）。
            let npos = args.len().saturating_sub(2);
            if !(2..=3).contains(&npos) {
                return Err(Error::wrong_args_with_usage(
                    "string match",
                    4,
                    args.len(),
                    "?-nocase? pattern string",
                ));
            }
            let (nocase, i) = if npos == 3 {
                let word = args[2].as_str();
                if word.len() > 1 && "-nocase".starts_with(word) {
                    (true, 3)
                } else {
                    // tclsh：Tcl_GetIndexFromObj 系前缀匹配失败 →
                    // TCL LOOKUP INDEX option <word>。
                    super::list::set_error_code(interp, &ec::lookup_index_option(&word));
                    return Err(Error::Msg(format!(
                        "bad option \"{}\": must be -nocase",
                        word
                    )));
                }
            } else {
                (false, 2)
            };
            let pattern = args[i].as_str();
            let text = args[i + 1].as_str();
            // D-22②：-nocase 逐字符简单折叠（原整串 to_lowercase——
            // İ 两字符展开与 tclsh 的单字符折叠相悖）。
            let fold = |s: &str| -> String {
                // 简单折叠：单字符（tclsh 的 İ→i；Rust 全折叠会出
                // i̇ 两字符——串 match 的逐字语义不兼容）。
                s.chars()
                    .map(|c| c.to_lowercase().next().unwrap_or(c))
                    .collect()
            };
            if nocase {
                Ok(Value::from_bool(glob_match(&fold(pattern), &fold(text))))
            } else {
                Ok(Value::from_bool(glob_match(pattern, text)))
            }
        }
        "first" => {
            if args.len() < 4 {
                return Err(Error::wrong_args("string first", 4, args.len()));
            }
            // string first needleString haystackString ?startIndex?
            let needle = args[2].as_str();
            let haystack = args[3].as_str();
            // D4：缓存命中 O(1)（未命中 SWAR 重算一次落箱）。
            let len = args[3].char_len();
            let start = if args.len() > 4 {
                match parse_tcl_index(args[4].as_str(), len) {
                    Some(v) => v.max(0) as usize,
                    None => return Err(bad_index(interp, args[4].as_str())),
                }
            } else {
                0
            };
            // The library's search, over bytes: a match of a valid UTF-8
            // needle lies on a character boundary, so the offset converts
            // back to characters with the D4 two-sided count (a late hit
            // counts the tiny suffix against the cached total instead of
            // re-walking the whole prefix).
            let pos = if needle.is_empty()
                || needle.len() > haystack.len()
                || start > haystack.len() - needle.len()
            {
                None
            } else {
                let from = char_byte_offset(haystack, start, len);
                haystack[from..]
                    .find(needle)
                    .map(|at| char_index_of_byte(haystack, from + at, len))
            };
            Ok(Value::from_int(pos.map_or(-1, |i| i as i64)))
        }
        "last" => {
            if args.len() < 4 {
                return Err(Error::wrong_args("string last", 4, args.len()));
            }
            // string last needleString haystackString ?lastIndex?
            let needle = args[2].as_str();
            let haystack = args[3].as_str();
            // A match must end at or before lastIndex (default: end of
            // string).  The char count is only needed for an explicit
            // index — D4 缓存后命中 O(1)，非 ASCII 的字节→字符回数也从
            // 近的一端走（T7 的 SWAR 地板 3.1µs → 缓存后只在改写后的
            // 首次查询出现）。For ASCII the char count IS the byte
            // length and char indexes are byte offsets.
            let total = args[3].char_len();
            let upto = if args.len() > 4 {
                let ascii = haystack.is_ascii();
                match parse_tcl_index(args[4].as_str(), total) {
                    // Negative index: no character is at or before it.
                    Some(i) if i < 0 => return Ok(Value::from_int(-1)),
                    Some(i) => {
                        let last = (i as usize).min(total.saturating_sub(1));
                        if ascii {
                            (last + 1).min(total)
                        } else {
                            char_byte_offset(haystack, last + 1, total)
                        }
                    }
                    None => return Err(bad_index(interp, args[4].as_str())),
                }
            } else {
                // No index: the whole string (a byte offset).
                haystack.len()
            };
            let pos = if needle.is_empty() || needle.len() > haystack.len() {
                None
            } else {
                str_rfind(haystack, needle, upto).map(|at| char_index_of_byte(haystack, at, total))
            };
            Ok(Value::from_int(pos.map_or(-1, |i| i as i64)))
        }
        "map" => {
            if args.len() < 4 || args.len() > 5 {
                return Err(Error::wrong_args_with_usage(
                    // D1 argv 契约（2026-12-06）：头 = 平面形；split 形
                    // 的头由 ns_split 转发器的 EnsRewrite 统一还原为调
                    // 用名（原 ends_with 判别式退役）。
                    "string map",
                    4,
                    args.len(),
                    crate::interp::usage::U_NOCASE_MAPPING_STRING,
                ));
            }
            let (nocase, idx) = if args.len() == 5 {
                // Tcl_GetIndexFromObj prefix form (`-no`... spells -nocase).
                let opt = args[2].as_str();
                if !(opt.len() > 1 && "-nocase".starts_with(opt)) {
                    super::list::set_error_code(
                        interp,
                        &format!(
                            "TCL LOOKUP INDEX option {}",
                            crate::value::tcl_quote(args[2].as_str())
                        ),
                    );
                    return Err(Error::Msg(format!(
                        "bad option \"{}\": must be -nocase",
                        args[2].as_str()
                    )));
                }
                (true, 3)
            } else {
                (false, 2)
            };
            // 主体（映射表后的输入）转 string 型（pin7 mapSubj 钉形——
            // args[2] 是映射表，不能走前置批标记）。list/dict 等非串
            // 内部表示整对象 shimmer 为 string（SetStringFromAny）。
            args[idx + 1].set_string_from_any();
            // tclsh: the map has to be a list, with an even number of
            // elements.
            let mapping = super::list::strict_list(interp, &args[idx])?;
            if mapping.len() % 2 != 0 {
                super::list::set_error_code(interp, ec::TCL_OPERATION_MAP_UNBALANCED);
                return Err(Error::Msg("char map list unbalanced".to_string()));
            }
            let sources: Vec<&str> = (0..mapping.len() / 2)
                .map(|k| mapping[2 * k].as_str())
                .collect();
            let targets: Vec<&str> = (0..mapping.len() / 2)
                .map(|k| mapping[2 * k + 1].as_str())
                .collect();
            // 空映射表 = 主体原值（oracle mapEmpty 钉形：共享主体，报告
            // 主体自身状态——纯字面量 → pure 1）。
            if sources.is_empty() {
                return Ok(args[idx + 1].clone());
            }
            let input = args[idx + 1].as_str();
            let result = if nocase {
                string_map_nocase(input, &sources, &targets)
            } else {
                string_map(input, &sources, &targets)
            };
            // StringMapCmd 恒走 unicode 路径重建 → 结果恒无字节表示
            //（pin7 mapRes / pin10 mapNoHit/mapNoCaseHit = string 0）。
            Ok(Value::new_string_no_rep(&result))
        }
        "repeat" => {
            if args.len() != 4 {
                return Err(Error::wrong_args("string repeat", 4, args.len()));
            }
            // 9.1 的 count 是 Tcl_Size（64 位）：有效整数超 i64（bignum）
            // 报 `integer value too large to represent` + ARITH IOVERFLOW，
            // 不是数字报 `expected integer but got "…"` + TCL VALUE
            // NUMBER（`string repeat ab 1+2` 仍是后者，实测钉形）——都在
            // 分配之前。
            let count = match crate::types::bignum::parse_int(args[3].as_str().trim()) {
                Some(crate::types::bignum::IntRep::I64(n)) => n,
                Some(_) => {
                    super::list::set_error_code(
                        interp,
                        ec::ARITH_IOVERFLOW_INTEGER_VALUE_TOO_LARGE_TO_REPRESENT,
                    );
                    return Err(Error::runtime(
                        "integer value too large to represent".to_string(),
                        crate::error::ErrorCode::Generic,
                    ));
                }
                None => {
                    super::list::set_error_code(interp, ec::TCL_VALUE_NUMBER);
                    return Err(Error::runtime(
                        format!("expected integer but got \"{}\"", args[3].as_str()),
                        crate::error::ErrorCode::Generic,
                    ));
                }
            };
            if count < 0 {
                return Ok(Value::empty());
            }
            // 空串的任意次重复是空串（TclStringRepeat 的 length == 0
            // 早退；也免去 4G 次空 push 的空转）。
            if str_val.is_empty() {
                return Ok(Value::empty());
            }
            // tclsh 9.1（TclStringRepeat）：count 超过 `TCL_SIZE_MAX-1`
            // 在分配前报 `max size for a Tcl value (9223372036854775807
            // bytes) exceeded` + TCL MEMORY；其后真去 alloc，失败报
            // `string size overflow: unable to alloc N bytes` + TCL
            // MEMORY。rtcl 急切物化，2 GiB 的预算之下按后者的形状拒绝
            // （预算内的分配仍可失败——fallible reserve，绝不中止进程）。
            let total = match (count as u128).checked_mul(str_val.len() as u128) {
                Some(t) if t > (i64::MAX - 1) as u128 => {
                    super::list::set_error_code(interp, ec::TCL_MEMORY);
                    return Err(Error::runtime(
                        format!("max size for a Tcl value ({} bytes) exceeded", i64::MAX),
                        crate::error::ErrorCode::Generic,
                    ));
                }
                Some(t) => t,
                None => {
                    super::list::set_error_code(interp, ec::TCL_MEMORY);
                    return Err(Error::runtime(
                        format!("max size for a Tcl value ({} bytes) exceeded", i64::MAX),
                        crate::error::ErrorCode::Generic,
                    ));
                }
            };
            // S21 wasm32 兼容：预算比较留在 u128 域（usize=u32 时
            // `t as usize` 先窄化会把 2^32 截成 0、守卫被绕过，随后逐
            // push 撑爆线性内存 → 不可捕获 trap）。预算内再窄化（≤
            // i32::MAX 两个目标都放得下）。
            if total > super::list::MAX_VALUE_BYTES as u128 {
                super::list::set_error_code(interp, ec::TCL_MEMORY);
                return Err(Error::runtime(
                    format!("string size overflow: unable to alloc {total} bytes"),
                    crate::error::ErrorCode::Generic,
                ));
            }
            let total = total as usize;
            let mut out = String::new();
            out.try_reserve(total)
                .map_err(|_| super::list::out_of_memory(interp, total))?;
            for _ in 0..count {
                out.push_str(&str_val);
            }
            Ok(string_op_result(&args[2], &out))
        }
        "reverse" => Ok(string_op_result(
            &args[2],
            &str_val.chars().rev().collect::<String>(),
        )),
        "replace" => {
            if args.len() < 5 {
                return Err(crate::interp::usage::wrong_args(
                    "string replace",
                    5,
                    args.len(),
                ));
            }
            // 主体转 string 型（pin7 replSubj 钉形）。结果的无字节态取
            // 决于源的 obj->bytes 位（lacks_str_rep 与本位独立，先后无涉）。
            // list/dict 等非串内部表示整对象 shimmer 为 string。
            args[2].set_string_from_any();
            let chars: Vec<char> = str_val.chars().collect();
            let len = chars.len() as i64;
            let first_raw = match parse_tcl_index(args[3].as_str(), chars.len()) {
                Some(v) => v,
                None => return Err(bad_index(interp, args[3].as_str())),
            };
            let last_raw = match parse_tcl_index(args[4].as_str(), chars.len()) {
                Some(v) => v,
                None => return Err(bad_index(interp, args[4].as_str())),
            };
            // tclCmdMZ.c StringRplcCmd: the empty-substring screen uses
            // the raw indices; an empty ORIGINAL string is the documented
            // exception (`first <= end < 0 <= last`) and still replaces.
            let end = len - 1;
            if last_raw < 0 || first_raw > end || last_raw < first_raw {
                // 空替换窗 = 主体原值（oracle StringRplcCmd 早退路径共享
                // 主体 obj——结果态 = 主体态）。
                return Ok(string_op_result(&args[2], str_val));
            }
            let first = first_raw.max(0).min(len) as usize;
            let tail = (last_raw.min(end) + 1).max(0).min(len) as usize;
            let new_str = if args.len() > 5 { args[5].as_str() } else { "" };
            let mut result: String = chars[..first].iter().collect();
            result.push_str(new_str);
            result.extend(&chars[tail..]);
            Ok(string_op_result(&args[2], &result))
        }
        "is" => {
            // string is class ?-strict? ?-failindex var? str
            let n = args.len();
            let class = resolve_is_class(interp, args[2].as_str())?;
            // char 级类别把主体转成 string 型（pin7 isSubj = string 1），
            // 但不落地字节（pin5 then_is：no-rep 主体仍 string 0）；
            // 数值/结构类别不转型（pin11：integer 主体仍 int rep）。
            if STRING_IS_CHAR_CLASSES.contains(&class) {
                args[n - 1].mark_string_type();
            }
            let mut strict = false;
            let mut failvar: Option<String> = None;
            // tclsh parses options only when there are more than four
            // words: `string is integer -strict` tests the literal word
            // "-strict" as the value.
            if n > 4 {
                let mut i = 3;
                while i + 1 < n {
                    // tclCmdMZ.c StringIsCmd: options are Tcl_GetIndexFromObj
                    // prefixes of "-strict"/"-failindex" (len > 1), and the
                    // failindex word must leave at least one word after the
                    // variable (`i+1 >= objc-1` in tclsh's trimmed objv).
                    let word = args[i].as_str();
                    if word.len() > 1 && "-strict".starts_with(word) {
                        strict = true;
                        i += 1;
                    } else if word.len() > 1 && "-failindex".starts_with(word) {
                        i += 1;
                        if i + 1 >= n {
                            return Err(Error::wrong_args_with_usage(
                                format!("string is {}", class),
                                5,
                                n,
                                "?-strict? ?-failindex var? str",
                            ));
                        }
                        failvar = Some(args[i].as_str().to_string());
                        i += 1;
                    } else {
                        super::list::set_error_code(
                            interp,
                            &format!("TCL LOOKUP INDEX option {}", crate::value::tcl_quote(word)),
                        );
                        return Err(Error::Msg(format!(
                            "bad option \"{}\": must be -strict or -failindex",
                            word
                        )));
                    }
                }
            }
            let test_val = args[n - 1].as_str();
            let (result, fail_at) = string_is_eval(&class, test_val, strict);
            // STR_IS_LIST 对应物（tclCmdMZ.c:1877 → TclListObjLength →
            // SetListFromAny）：is-list 解析成功把主体转 list 内部表示
            // （oracle 2026-12-15 钉形——`string is list $v` 后 $v 报
            // "value is a list ... string representation"；失败对象原样）。
            // 串面 copy-parse 已在上行，这里只落箱（install 跳过非 None
            // rep 与 imm）。is-dict 的对应面 oracle 为异形（dict rep 处
            // 置），不动——报告记录。
            if result && class == "list" {
                args[n - 1].as_list();
            }
            if !result {
                if let (Some(var), Some(idx)) = (failvar.as_deref(), fail_at) {
                    let _ = interp.set_var(var, Value::from_int(idx as i64));
                }
            }
            Ok(Value::from_bool(result))
        }
        "cat" => {
            // string cat str1 ?str2 ...?
            // lazy-string 白名单（§6）：全宿主句柄且 ≥2 个时免物化折叠拼接
            // （「拼接→转码 ≡ 转码→拼接」，合法标量值）；concat 产出新槽
            // （1 引用起算，所有权移交 from_host_str）。单参数宿主形退化为
            // 共享原值的克隆（Value 引用计数，不转手池引用）。其余形态走
            // 既有物化路径。
            if args.len() == 3 {
                if args[2].host_str_handle().is_some() {
                    return Ok(args[2].clone());
                }
            } else if args.len() > 3 {
                let handles: Option<Vec<u32>> =
                    args[2..].iter().map(Value::host_str_handle).collect();
                if let Some(handles) = handles {
                    // 折叠：首个 acc 借自参数（非持有）；每步产出新槽后
                    // 释放上一轮**持有的**中间槽（concat 借用语义，见
                    // HostStringBacking::concat）。≥2 参数时最终 acc 恒为
                    // 持有态 → 所有权移交 from_host_str。
                    let folded = crate::host_string::with_backing(|bk| {
                        let mut it = handles.into_iter();
                        let mut acc = it.next()?;
                        let mut owned = false;
                        for h in it {
                            let next = bk.concat(acc, h);
                            if owned {
                                bk.release(acc);
                            }
                            acc = next;
                            owned = true;
                        }
                        Some(acc)
                    });
                    // with_backing 的 R 本身已是 Option<u32>（闭包内的 ?），
                    // 外层再 flatten 一层。
                    if let Some(idx) = folded.flatten() {
                        return Ok(Value::from_host_str(idx));
                    }
                }
            }
            // TclStringCat: when at most one argument is non-empty, the
            // non-empty object itself is returned (preserving its internal
            // representation; string-29.5..29.9/29.11..29.15).  Empty string
            // arguments are skipped for this check.
            let mut non_empty: Option<&Value> = None;
            let mut count_non_empty = 0usize;
            for arg in &args[2..] {
                // Avoid materializing a list/bytearray operand's string rep
                // just to test emptiness (string-29.5..9 expect the returned
                // sole non-empty object to keep "no string representation").
                let empty = if let Some(list) = arg.as_list_ref() {
                    list.is_empty()
                } else if let Some(b) = arg.bytes_rep() {
                    b.is_empty()
                } else {
                    arg.as_str().is_empty()
                };
                if !empty {
                    count_non_empty += 1;
                    non_empty = Some(arg);
                }
            }
            if count_non_empty <= 1 {
                if let Some(only) = non_empty {
                    return Ok(only.clone());
                }
            }
            let mut result = String::new();
            for arg in &args[2..] {
                result.push_str(arg.as_str());
            }
            // 结果态由**首操作数**领（catRes 首纯 → string 1；
            // catNoRep 首 no-rep → string 0——pin10 钉形）。无参 cat =
            // 空串（string-29.1：`string cat` 合法）。
            Ok(match args.get(2) {
                Some(first) => string_op_result(first, &result),
                // mem_epoch 归区面：cat 结果 = 分派体内新鲜串。
                None => Value::from_string_fresh(result),
            })
        }
        "byterange" => {
            if args.len() != 5 {
                return Err(Error::wrong_args_with_usage(
                    "string byterange",
                    5,
                    args.len(),
                    "string first last",
                ));
            }
            let bytes = str_val.as_bytes();
            let len = bytes.len() as i64;
            let first_raw = match parse_tcl_index(args[3].as_str(), bytes.len()) {
                Some(v) => v,
                None => return Err(bad_index(interp, args[3].as_str())),
            };
            let last_raw = match parse_tcl_index(args[4].as_str(), bytes.len()) {
                Some(v) => v,
                None => return Err(bad_index(interp, args[4].as_str())),
            };
            let first = first_raw.max(0);
            let last = last_raw.min(len - 1);
            if first <= last && first < len {
                let end = (last + 1).min(len);
                let s = String::from_utf8_lossy(&bytes[first as usize..end as usize]);
                Ok(Value::from_str(&s))
            } else {
                Ok(Value::empty())
            }
        }
        "wordstart" => {
            if args.len() != 4 {
                return Err(Error::wrong_args_with_usage(
                    "string wordstart",
                    4,
                    args.len(),
                    "string index",
                ));
            }
            let chars: Vec<char> = str_val.chars().collect();
            let len = chars.len();
            // tclCmdMZ.c StringStartCmd: index >= length clamps to the
            // last char; a NON-word char at the index is returned as-is
            // (the backward scan starts only from a word char).
            let idx = match parse_tcl_index(args[3].as_str(), len) {
                Some(v) => {
                    if len == 0 {
                        0
                    } else {
                        v.max(0).min(len as i64 - 1) as usize
                    }
                }
                None => return Err(bad_index(interp, args[3].as_str())),
            };
            if idx > 0 && !is_word_char(chars[idx]) {
                return Ok(Value::from_int(idx as i64));
            }
            let mut start = idx;
            while start > 0 && is_word_char(chars[start - 1]) {
                start -= 1;
            }
            Ok(Value::from_int(start as i64))
        }
        // 9.1 TIP 586：在 index 前插入（index 0 = 头部；end± 同
        // parse_tcl_index 语义，截到 0..len——oracle: insert abc 1 xy =
        // axybc、insert abc end xy = abcxy）。
        //
        // rep 纯度面按 tclsh 的**构造形状**逐位钉形（rep_result_bits91，
        // tclCompCmdsSZ.c TclCompileStringInsertCmd 三形 + tclStringObj.c
        // TclStringReplace/TclStringCat 语义）：
        // - index==0 形 = concat(插入串, 主体)（SWAP+STR_CONCAT1 2）；
        // - end 形   = concat(主体, 插入串)（STR_CONCAT1 2）；
        //   两形操作数为**原值**（字面量共享 → 不走 in-place）→ 全 Tcl_NewObj
        //   + SetObjLength → string 型 + 字节面；单操作数空 → 原值原样
        //   返回（rep 位保留）；
        // - 中间形   = range/range/concat——range 把主体转 string 型；
        //   前后段为**新构造值**（不共享 → in-place 拼接）：ASCII 主体段
        //   带字节（Tcl_GetRange 单字节快路径）→ in-place 落首段、
        //   TclFreeInternalRep → **pure + 字节面**；多字节主体段走 unicode
        //   路径无字节 → uniChar 分支 → **string 型无字节**；插入串无字
        //   节表示（no-rep 值）同落 uniChar 分支。
        "insert" => {
            let chars: Vec<char> = str_val.chars().collect();
            let len = chars.len() as i64;
            // StringInsertCmd resolves the index with endValue = length
            // (`insert 0123 end-2 _` = 01_23, not end-1's 0_123).
            let idx = match parse_tcl_index_end(args[3].as_str(), len) {
                Some(v) => v.clamp(0, len),
                None => return Err(bad_index(interp, args[3].as_str())),
            };
            let at = idx as usize;
            let ins_val = &args[4];
            if at == 0 {
                // prepend 形：concat(插入串, 主体)——操作数为原值。
                return Ok(concat2_rep_result(ins_val, &args[2]));
            }
            if at == chars.len() {
                // append 形：concat(主体, 插入串)。
                return Ok(concat2_rep_result(&args[2], ins_val));
            }
            // 中间形：range 语义触发的主体转型（STR_RANGE 的
            // SetStringFromAny 律，S 轮 string-4.16 机制族）。
            args[2].mark_string_type();
            let mut out = String::with_capacity(str_val.len() + ins_val.as_str().len());
            out.extend(&chars[..at]);
            out.push_str(ins_val.as_str());
            out.extend(&chars[at..]);
            if chars.iter().any(|&c| (c as u32) > 0x7F) || ins_val.lacks_str_rep() {
                // 多字节主体段（GetRange unicode 路径）/插入串无字节 →
                // uniChar 分支 → string 型、无字节表示。
                Ok(Value::new_string_no_rep(&out))
            } else {
                // ASCII 段带字节 → in-place 拼落首段、内转 freed →
                // pure + 字节面（oracle insLitRes = pure 1 钉形）。
                // mem_epoch 归区面：结果新鲜串。
                Ok(Value::from_string_fresh(out))
            }
        }
        "wordend" => {
            if args.len() != 4 {
                return Err(Error::wrong_args_with_usage(
                    "string wordend",
                    4,
                    args.len(),
                    "string index",
                ));
            }
            let chars: Vec<char> = str_val.chars().collect();
            let len = chars.len();
            // tclCmdMZ.c StringEndCmd: an index at/past the end is the
            // string length; a non-word char at the index advances one.
            let idx = match parse_tcl_index(args[3].as_str(), len) {
                Some(v) => v.max(0),
                None => return Err(bad_index(interp, args[3].as_str())),
            };
            if idx >= len as i64 {
                return Ok(Value::from_int(len as i64));
            }
            let mut end = idx as usize;
            while end < len && is_word_char(chars[end]) {
                end += 1;
            }
            if end == idx as usize {
                end += 1;
            }
            Ok(Value::from_int(end as i64))
        }
        _ => Err(Error::runtime(
            format!("unknown string subcommand: {}", subcmd),
            crate::error::ErrorCode::InvalidOp,
        )),
    }
}

/// Parse `-nocase` / `-length N` for `string compare/equal`, mirroring
/// tclsh's C loop: with exactly two words left after the subcommand no
/// option parsing happens at all (`string compare -nocase a` compares the
/// literal strings), and with more words every word before the final two
#[cold]
#[inline(never)]
fn unicode_eq_nocase(a: &str, b: &str) -> bool {
    let al = a.to_lowercase();
    let bl = b.to_lowercase();
    al == bl
}

/// must be a recognized option (`string compare a b c` → bad option "a").
fn parse_compare_args<'a>(
    interp: &mut Interp,
    args: &'a [Value],
    name: &str,
) -> Result<(bool, Option<usize>, &'a Value, &'a Value)> {
    let n = args.len();
    // tclCmdMZ.c StringCmpCmd/StringEqualCmd: `objc < 3 || objc > 6` is
    // the wrong-#-args form, checked BEFORE any option parsing (a 7th
    // word is never read as an option).
    if n < 4 || n > 7 {
        return Err(Error::wrong_args_with_usage(
            format!("string {}", name),
            4,
            n,
            "?-nocase? ?-length int? string1 string2",
        ));
    }
    let mut nocase = false;
    let mut length: Option<usize> = None;
    let mut i = 2;
    while i + 2 < n {
        // Option words are the *prefixes* of "-nocase"/"-length" longer
        // than one char (`-n`, `-len`, ...), as Tcl's strncmp parser.
        let word = args[i].as_str();
        if word.len() > 1 && "-nocase".starts_with(word) {
            nocase = true;
            i += 1;
        } else if word.len() > 1 && "-length".starts_with(word) {
            i += 1;
            // The value must still leave two positional strings.
            if i >= n - 2 {
                return Err(Error::wrong_args_with_usage(
                    format!("string {}", name),
                    4,
                    n,
                    "?-nocase? ?-length int? string1 string2",
                ));
            }
            // TclGetWideIntFromObj: a parsed bignum outside i64 is the
            // ARITH IOVERFLOW face, not "expected integer".
            let v = match crate::types::bignum::parse_int(args[i].as_str().trim()) {
                Some(crate::types::bignum::IntRep::I64(v)) => v,
                Some(_) => {
                    crate::interp::commands::list::set_error_code(
                        interp,
                        ec::ARITH_IOVERFLOW_INTEGER_VALUE_TOO_LARGE_TO_REPRESENT,
                    );
                    return Err(Error::runtime(
                        "integer value too large to represent".to_string(),
                        crate::error::ErrorCode::Generic,
                    ));
                }
                None => {
                    crate::interp::commands::list::set_error_code(interp, ec::TCL_VALUE_NUMBER);
                    return Err(Error::runtime(
                        format!("expected integer but got \"{}\"", args[i].as_str()),
                        crate::error::ErrorCode::Generic,
                    ));
                }
            };
            // Negative lengths mean "compare the whole string".
            length = if v < 0 { None } else { Some(v as usize) };
            i += 1;
        } else {
            crate::interp::commands::list::set_error_code(
                interp,
                &format!("TCL LOOKUP INDEX option {}", crate::value::tcl_quote(word)),
            );
            return Err(Error::runtime(
                format!("bad option \"{}\": must be -nocase or -length", word),
                crate::error::ErrorCode::InvalidOp,
            ));
        }
    }
    // 串引用**不物化**（equal/compare 臂的空操作数快径先于 as_str——
    // expr-52.1 律：oracle 的串比较对 canonical list × 空串操作数不
    // 落地串表示）。
    Ok((nocase, length, &args[n - 2], &args[n - 1]))
}

/// Compare strings in external Tcl codepoint order.  The internal bridge
/// for lone surrogates (F0000..F07FF) and the supplementary-PUA alias
/// block (E000..E7FF) must sort at their external code points (D800..DFFF
/// and F0000..F07FF respectively); ordinary UTF-8 byte order already
/// matches codepoint order, so only strings containing those chars need
/// the mapped walk.
fn external_str_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    fn aliased(s: &str) -> bool {
        s.chars().any(|c| {
            let cp = c as u32;
            (0xE000..0xE800).contains(&cp) || (0xF0000..0xF0800).contains(&cp)
        })
    }
    if !aliased(a) && !aliased(b) {
        return a.cmp(b);
    }
    let mut ai = a.chars().map(rtcl_unicode::internal_to_external_cp);
    let mut bi = b.chars().map(rtcl_unicode::internal_to_external_cp);
    loop {
        match (ai.next(), bi.next()) {
            (Some(x), Some(y)) => match x.cmp(&y) {
                std::cmp::Ordering::Equal => continue,
                ord => return ord,
            },
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
        }
    }
}

fn truncate_chars(s: &str, length: Option<usize>) -> String {
    match length {
        Some(n) => s.chars().take(n).collect(),
        None => s.to_string(),
    }
}

/// The character index of byte offset `at` (a char boundary) in `s`:
/// the offset minus its UTF-8 continuation bytes, counted from the
/// nearer end (D4: `total` is the cached whole-string char length, so a
/// late offset counts the tiny suffix instead of re-walking the whole
/// prefix — T7's SWAR floor 3.1µs/24KB drops to O(min(at, len−at))
/// bytes on either side).  The two answers are the same number: chars
/// ≡ bytes − continuations over any char-boundary slice of valid
/// UTF-8.
fn char_index_of_byte(s: &str, at: usize, total: usize) -> usize {
    let suffix = s.len() - at;
    if suffix < at {
        total - char_len_of(&s[at..])
    } else {
        at - count_continuations(&s.as_bytes()[..at])
    }
}

/// Reverse substring search over `hay[..end]` (`end` a char boundary):
/// the last match's byte offset, or `None`.  A complete backward
/// candidate walk: every match's final byte is the needle's final
/// byte, so the candidates are exactly the positions of that byte, and
/// each is verified whole — no shift heuristic, nothing skipped.  (A
/// Horspool shift table is only proven for forward scans — its
/// coverage argument fails for windows to the left of the current one,
/// and a reverse variant missed rightmost matches in brute-force
/// cross-checks.)  The standard library's reverse search (Two-Way)
/// picks its skip byte by factorization, so a needle whose filter byte
/// sits at every position of the text (spaces over space-free text)
/// degenerates to a full comparison per position (P15: 47µs vs tclsh
/// 14 on 24KB).  Byte-level matching is safe: a valid UTF-8 needle can
/// only byte-match at a character boundary of the haystack (the same
/// argument `first`'s byte search rides).
fn str_rfind(hay: &str, needle: &str, end: usize) -> Option<usize> {
    let n = needle.len();
    let h = hay.as_bytes();
    if n == 0 || n > end {
        return None;
    }
    let last = needle.as_bytes()[n - 1];
    let mut q = end;
    loop {
        // Backward scan for the next candidate's final byte in h[..q].
        let found = rmemchr_byte(&h[..q], last)?;
        let e = found + 1;
        if e >= n && &h[e - n..e] == needle.as_bytes() {
            return Some(e - n);
        }
        q = found;
    }
}

/// Backward search for byte `b` in `bytes`: the index of its last
/// occurrence, or `None`.  Word-at-a-time: `(w ^ broadcast)` has a zero
/// byte exactly where `b` sat, and the strlen mask marks it; the walk
/// is one u64 test per eight bytes (the plain `rposition` scalar walk
/// cost ~0.4ns/byte — a 24KB miss scanned 10µs, P15's `string last`
/// miss and early-hit shapes).
fn rmemchr_byte(bytes: &[u8], b: u8) -> Option<usize> {
    const LO: u64 = 0x0101_0101_0101_0101;
    const HI: u64 = 0x8080_8080_8080_8080;
    let broadcast = LO.wrapping_mul(b as u64);
    let (chunks, rem) = bytes.split_at(bytes.len() - bytes.len() % 8);
    // The remainder sits above the chunked words — search it first.
    if let Some(p) = rem.iter().rposition(|&c| c == b) {
        return Some(chunks.len() + p);
    }
    let mut i = chunks.len();
    while i >= 8 {
        i -= 8;
        let chunk = &chunks[i..i + 8];
        let w = u64::from_le_bytes(chunk.try_into().unwrap()) ^ broadcast;
        // The mask carries borrow false-marks (a 0x01 byte after a
        // marked 0x00 reads 0xFF), so it is only a word REJECT — a
        // flagged word is refined byte by byte, high to low.
        let m = w.wrapping_sub(LO) & !w & HI;
        if m != 0 {
            for k in (0..8).rev() {
                if chunk[k] == b {
                    return Some(i + k);
                }
            }
        }
    }
    None
}

/// The byte offset where character `ci` starts (`s.len()` past the
/// end), counted from the nearer end: `total` is the cached whole-string
/// char length (D4), so `end-10`-shaped offsets take ~10 backward steps
/// instead of a whole-string boundary walk (rng-uni was 15µs/op on
/// 24KB).  ASCII stays the byte offset.  The walk is value-free — skip
/// continuation bytes, no decode — and lands on the same boundary the
/// forward `char_indices` walk named (both answers are THE char
/// boundary of the same ordinal).
fn char_byte_offset(s: &str, ci: usize, total: usize) -> usize {
    if s.is_ascii() {
        return ci.min(s.len());
    }
    let ci = ci.min(total);
    let from_end = total - ci;
    let bytes = s.as_bytes();
    // 尾端明显更近才倒走（2:1 偏向头端）：倒走每字符要退着找前导字节
    // （内层连续字节循环 + is_char_boundary 检查），每步比头端的
    // 「一次 utf8_char_len 跳过」贵约一倍——正中（end-6000/6000 形）
    // 倒走反而 3 倍慢，实测钉形。
    if from_end * 2 < ci {
        // 尾端近：从串尾向前找第 from_end 个字符边界（s.len() 是"其后
        // 0 个字符"的边界，退一步即末字符起点）。
        let mut i = bytes.len();
        let mut left = from_end;
        while left > 0 {
            i -= 1;
            while !s.is_char_boundary(i) {
                i -= 1;
            }
            left -= 1;
        }
        i
    } else {
        // 头端近：值无关的边界走（每字符一次 utf8_char_len 跳过，不解
        // 码；实测 ~0.4ns/字符，比 char_indices().nth 快约一倍）。
        let mut i = 0usize;
        let mut left = ci;
        while left > 0 {
            i += utf8_char_len(bytes[i]);
            left -= 1;
        }
        i.min(bytes.len())
    }
}

/// `s` from character `start` up to (not including) character `end`.
#[allow(dead_code)]
fn char_slice(s: &str, start: usize, end: usize, total: usize) -> &str {
    &s[char_byte_offset(s, start, total)..char_byte_offset(s, end, total)]
}

/// trim 族结果的视图形（P3 表示层共享）：裁剪结果 = 源串连续子切片 →
/// 子串视图（父堆串可共享时零拷贝；内联父/append 过的缓冲回落拷贝）。
/// trim 族不置 string-type 位（REP_FLAG_STRING_TYPE 注的既有裁决——
/// 今日 from_str 同形）。≤16B 结果直走 from_str 旧径（短径代码形态
/// 与视图前一致——视图收益面在 >16B 堆载荷）。
fn substring_view_or_copy(parent: &Value, full: &str, part: &str) -> Value {
    if part.len() <= crate::value::INLINE_STR_MAX {
        return Value::from_str(part);
    }
    let start = part.as_ptr() as usize - full.as_ptr() as usize;
    parent.str_view_of(start, start + part.len())
}

/// A word character for wordend/wordstart: Tcl_UniCharIsWordChar
///（tclUtf.c:2241 = ALPHA_BITS | DIGIT_BITS | PC——连接标点 U+203F/U+2040
/// 是词字符，string-21.12 oracle 钉形）→ rtcl-unicode::is_word 单源表
///（与 `string is wordchar`、regexp \w 同源）。
fn is_word_char(c: char) -> bool {
    unicode::is_word(c)
}

/// 范围/替换/翻转/重复/拼接族的结果构造位（string-4.16 机制族，
/// pin7/pin9/pin10 oracle 钉形）：结果恒 string 型
///（SetStringFromAny 位）；无字节表示态**仅当源无字节表示**——
/// Tcl_GetRange/StringReplace/TclStringRepeat 的
/// AppendUnicodeToUnicodeRep 只在源 bytes != NULL 时把字节带入新 obj
///（indexRangeNoRep/revNoRep/repeatNoRep/catNoRep = string 0，
/// rangeRes/replRes/revRes/repRes/catRes = string 1）。`map` 例外——
/// 恒无字节表示（StringMapCmd 恒走 unicode 重建路径）。
fn string_op_result(src: &Value, text: &str) -> Value {
    if src.lacks_str_rep() {
        Value::new_string_no_rep(text)
    } else {
        let v = Value::from_str(text);
        v.mark_string_type();
        v
    }
}

/// concat(两个**原值**操作数) 的 rep 位结果（string insert 前插/尾插形；
/// Tcl_ConcatObj 双操作数慢路径：操作数为共享字面量/变量原值 → 不走
/// in-place → Tcl_NewObj + Tcl_SetObjLength（内含 SetStringFromAny）→
/// string 型 + 字节面；单操作数空 → `return objv[first]` 另一操作数
/// **原样**返回（rep 位保留，oracle `insert abc 0 ""` = 主体原值钉形）；
/// 任一操作数无字节表示 → uniChar 分支 → string 型无字节）。
fn concat2_rep_result(a: &Value, b: &Value) -> Value {
    if a.as_str().is_empty() {
        return b.clone();
    }
    if b.as_str().is_empty() {
        return a.clone();
    }
    let mut s = String::with_capacity(a.as_str().len() + b.as_str().len());
    s.push_str(a.as_str());
    s.push_str(b.as_str());
    if a.lacks_str_rep() || b.lacks_str_rep() {
        return Value::new_string_no_rep(&s);
    }
    let v = Value::from_str(&s);
    v.mark_string_type();
    v
}

/// Tcl titlecase (UCS4ToTitle, tclUtf.c): only Ll characters with a simple
/// (1:1) uppercase move; Lu and Lt characters are already "titled", and
/// characters whose uppercase expands to multiple chars (ß, ﬀ, ...) have no
/// entry in Tcl's table, so they stay. Georgian Mkhedruli (U+10D0..U+10FF)
/// carry Tcl's special case mode 0x7: `string toupper` maps them to Mtavruli
/// but their titlecase is themselves.
#[derive(Clone, Copy)]
enum CaseMode {
    Lower,
    Upper,
    Title,
}

/// `string tolower/toupper/totitle string ?first? ?last?`：仅转换
/// 指定索引区间（tclsh 8.6.17），区间外原样保留。
fn string_case_range(
    interp: &mut Interp,
    s: &str,
    args: &[Value],
    mode: CaseMode,
) -> Result<Value> {
    let name = match mode {
        CaseMode::Lower => "tolower",
        CaseMode::Upper => "toupper",
        CaseMode::Title => "totitle",
    };
    if args.len() > 5 {
        return Err(Error::wrong_args_with_usage(
            format!("string {}", name),
            1,
            args.len(),
            "string ?first? ?last?",
        ));
    }
    if args.len() == 3 {
        let out = match mode {
            CaseMode::Lower => s.to_lowercase(),
            CaseMode::Upper => s.to_uppercase(),
            CaseMode::Title => {
                let mut chars = s.chars();
                match chars.next() {
                    Some(first) => {
                        let mut out = String::new();
                        out.push(to_titlecase(first));
                        for c in chars {
                            if ('\u{1C90}'..='\u{1CBF}').contains(&c) {
                                out.push(c);
                            } else {
                                out.push(to_lower_simple(c));
                            }
                        }
                        out
                    }
                    None => String::new(),
                }
            }
        };
        return Ok(Value::from_str(&out));
    }
    let chars: Vec<char> = s.chars().collect();
    let first = match parse_tcl_index(args[3].as_str(), chars.len()) {
        Some(v) => v,
        None => return Err(bad_index(interp, args[3].as_str())),
    };
    let last_raw = match args.get(4) {
        Some(v) => match parse_tcl_index(v.as_str(), chars.len()) {
            Some(v) => v,
            None => return Err(bad_index(interp, v.as_str())),
        },
        None => first.max(0),
    };
    let len = chars.len() as i64;
    let start = first.max(0);
    let end = last_raw.min(len - 1);
    if len == 0 || start > end || start >= len {
        return Ok(Value::from_str_fresh(s));
    }
    let mut out = String::with_capacity(s.len());
    for (i, c) in chars.iter().enumerate() {
        let i = i as i64;
        if i < start || i > end {
            out.push(*c);
            continue;
        }
        match mode {
            CaseMode::Lower => out.extend(c.to_lowercase()),
            CaseMode::Upper => out.extend(c.to_uppercase()),
            CaseMode::Title => {
                if i == start {
                    out.push(to_titlecase(*c));
                } else if ('\u{1C90}'..='\u{1CBF}').contains(c) {
                    out.push(*c);
                } else {
                    out.push(to_lower_simple(*c));
                }
            }
        }
    }
    // mem_epoch 归区面（string toupper/tolower/totitle 结果）。
    Ok(Value::from_string_fresh(out))
}

fn to_titlecase(c: char) -> char {
    // The uppercase paired digraphs (ǄǇǊǱ, table mode 0x3) titlecase to the
    // following title form (+1), even though they are Lu and all other Lu
    // characters are returned unchanged.
    match c {
        'Ǆ' => return 'ǅ',
        'Ǉ' => return 'ǈ',
        'Ǌ' => return 'ǋ',
        'Ǳ' => return 'ǲ',
        _ => {}
    }
    if ('\u{10D0}'..='\u{10FF}').contains(&c) || !unicode::is_ll(c) {
        return c;
    }
    let mut up = c.to_uppercase();
    match (up.next(), up.next()) {
        (Some(u), None) => match u {
            // Digraph letters: Tcl's titlecase is the following title form
            // (ǳ→ǲ, ǆ→ǅ, ǉ→ǈ, ǌ→ǋ), not the plain capital digraph.
            'Ǳ' => 'ǲ',
            'Ǆ' => 'ǅ',
            'Ǉ' => 'ǈ',
            'Ǌ' => 'ǋ',
            _ => u,
        },
        _ => c,
    }
}

/// Tcl's simple per-character lowercase (TclUCS4ToLower): the first char of
/// the (possibly full) mapping is the simple mapping in every current
/// Unicode case-expansion (e.g. U+0130 -> "i\u{307}", simple U+0069).
fn to_lower_simple(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// Tcl boolean: 0/1 or an unambiguous prefix of true/false/yes/no/on/off
/// (case-insensitive).
fn tcl_boolean_value(s: &str) -> Option<bool> {
    if s == "0" {
        return Some(false);
    }
    if s == "1" {
        return Some(true);
    }
    if s.is_empty() {
        return None;
    }
    let lower = s.to_lowercase();
    const WORDS: [&str; 6] = ["true", "false", "yes", "no", "on", "off"];
    let hits: Vec<&str> = WORDS
        .iter()
        .copied()
        .filter(|w| w.starts_with(lower.as_str()))
        .collect();
    match hits.as_slice() {
        ["true"] | ["yes"] | ["on"] => Some(true),
        ["false"] | ["no"] | ["off"] => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use crate::interp::Interp;

    // -- subcommand resolution / arity / string is --

    #[test]
    fn test_string_subcmd_prefix_and_arity() {
        let mut interp = Interp::new();
        assert_eq!(interp.eval("string len abc").unwrap().as_str(), "3");
        // 9.1 移除 bytelength（oracle 钉形）——unknown subcommand
        let msg = interp.eval(r#"catch {string byt abc} m; set m"#).unwrap();
        assert!(msg
            .as_str()
            .starts_with("unknown or ambiguous subcommand \"byt\""));
        assert_eq!(interp.eval("string cat").unwrap().as_str(), "");
        let msg = interp.eval(r#"catch {string to abc} m; set m"#).unwrap();
        assert_eq!(
            msg.as_str(),
            // oracle string-1.1 钉形列表（insert 入列，bytelength 不入）
            "unknown or ambiguous subcommand \"to\": must be cat, compare, equal, first, index, insert, is, last, length, map, match, range, repeat, replace, reverse, tolower, totitle, toupper, trim, trimleft, trimright, wordend, or wordstart"
        );
        let msg = interp
            .eval(r#"catch {string trim a b c d} m; set m"#)
            .unwrap();
        assert_eq!(
            msg.as_str(),
            r#"wrong # args: should be "string trim string ?chars?""#
        );
    }

    #[test]
    fn test_string_is_prefix_strict_failindex() {
        let mut interp = Interp::new();
        // Class prefixes resolve; ambiguous/bad classes use tclsh wording.
        assert_eq!(interp.eval("string is ent 123").unwrap().as_str(), "1");
        assert_eq!(interp.eval("string is wor a_b").unwrap().as_str(), "1");
        let msg = interp.eval(r#"catch {string is d 5} m; set m"#).unwrap();
        assert!(msg.as_str().starts_with("ambiguous class \"d\":"));
        // Empty strings pass unless -strict (list stays valid).
        assert_eq!(interp.eval("string is integer {}").unwrap().as_str(), "1");
        assert_eq!(
            interp
                .eval("string is integer -strict {}")
                .unwrap()
                .as_str(),
            "0"
        );
        assert_eq!(
            interp.eval("string is list -strict {}").unwrap().as_str(),
            "1"
        );
        // -failindex is written on failure only, at the failing char.
        let r = interp
            .eval("unset -nocomplain ix; string is alpha -failindex ix ab1")
            .unwrap();
        assert_eq!(r.as_str(), "0");
        assert_eq!(interp.eval("set ix").unwrap().as_str(), "2");
        let r = interp
            .eval("unset -nocomplain ix; string is digit -failindex ix 123")
            .unwrap();
        assert_eq!(r.as_str(), "1");
        assert_eq!(interp.eval("info exists ix").unwrap().as_str(), "0");
    }

    // -- string equal -length --

    #[test]
    fn test_string_equal_length() {
        let mut interp = Interp::new();
        let r = interp
            .eval(r#"string equal -length 3 "abcdef" "abcxyz""#)
            .unwrap();
        assert_eq!(r.as_str(), "1");
    }

    #[test]
    fn test_string_equal_length_nocase() {
        let mut interp = Interp::new();
        let r = interp
            .eval(r#"string equal -nocase -length 3 "ABCdef" "abcxyz""#)
            .unwrap();
        assert_eq!(r.as_str(), "1");
    }

    #[test]
    fn test_string_equal_length_mismatch() {
        let mut interp = Interp::new();
        let r = interp
            .eval(r#"string equal -length 4 "abcdef" "abcxyz""#)
            .unwrap();
        assert_eq!(r.as_str(), "0");
    }

    // -- string compare -length --

    #[test]
    fn test_string_compare_length() {
        let mut interp = Interp::new();
        // First 2 chars of "abc" and "abd" are both "ab" → equal
        let r = interp
            .eval(r#"string compare -length 2 "abc" "abd""#)
            .unwrap();
        assert_eq!(r.as_str(), "0");
        // First 3 chars differ: "abc" < "abd"
        let r2 = interp
            .eval(r#"string compare -length 3 "abc" "abd""#)
            .unwrap();
        assert_eq!(r2.as_str(), "-1");
    }

    #[test]
    fn test_string_compare_nocase_length() {
        let mut interp = Interp::new();
        let r = interp
            .eval(r#"string compare -nocase -length 5 "Hello World" "HELLO THERE""#)
            .unwrap();
        assert_eq!(r.as_str(), "0");
    }

    // -- string byterange --

    #[test]
    fn test_string_byterange() {
        let mut interp = Interp::new();
        let r = interp.eval(r#"string byterange "hello" 0 2"#).unwrap();
        assert_eq!(r.as_str(), "hel");
    }

    #[test]
    fn test_string_byterange_end() {
        let mut interp = Interp::new();
        let r = interp.eval(r#"string byterange "hello" 2 end"#).unwrap();
        assert_eq!(r.as_str(), "llo");
    }

    // -- string wordstart / wordend --

    #[test]
    fn test_string_wordstart() {
        let mut interp = Interp::new();
        let r = interp
            .eval(r#"string wordstart "hello world foo" 6"#)
            .unwrap();
        assert_eq!(r.as_str(), "6");
    }

    #[test]
    fn test_string_wordstart_at_word_begin() {
        let mut interp = Interp::new();
        let r = interp.eval(r#"string wordstart "hello world" 0"#).unwrap();
        assert_eq!(r.as_str(), "0");
    }

    #[test]
    fn test_string_wordend() {
        let mut interp = Interp::new();
        let r = interp
            .eval(r#"string wordend "hello world foo" 6"#)
            .unwrap();
        assert_eq!(r.as_str(), "11");
    }

    #[test]
    fn test_string_wordend_at_end() {
        let mut interp = Interp::new();
        let r = interp.eval(r#"string wordend "hello" 0"#).unwrap();
        assert_eq!(r.as_str(), "5");
    }

    #[test]
    fn test_string_case_index_range() {
        let mut interp = Interp::new();
        assert_eq!(
            interp.eval("string toupper abcdef 2").unwrap().as_str(),
            "abCdef"
        );
        assert_eq!(
            interp
                .eval("string toupper abcdef 2 end+5")
                .unwrap()
                .as_str(),
            "abCDEF"
        );
        assert_eq!(
            interp.eval("string toupper abcdef -1").unwrap().as_str(),
            "Abcdef"
        );
        assert_eq!(
            interp.eval("string totitle abcdef 2 4").unwrap().as_str(),
            "abCdef"
        );
    }
}
