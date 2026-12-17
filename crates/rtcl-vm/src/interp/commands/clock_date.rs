//! clock scan 引擎的忠实移植面（2026-12-10，第二轮 clock-gate 余差清退）：
//!
//! * tclGetDate.y/tclDate.c：自由格式文法的整 port——bison LALR 表
//!   （yypact/yydefact/yypgoto/yydefgoto/yytable/yycheck/yystos/yyr1/
//!   yyr2 逐值照抄）+ TclDatelex 字符级 lexer（位数分派 tUNUMBER/
//!   tISOBAS6/tISOBAS8/tISOBASL、溢出 tID、SP token）+ TclDateerror
//!   消息面（「syntax error (characters a-b)」——含 a>b 的残留
//!   last_column 形，yylloc = yyparse 局部 {1,1,1,1} 初值一并移植）；
//! * tclClock.c 的 ClockFreeScan/ClockCalcRelTime/ClockScanCommit/
//!   ClockValidDate/ClockAssembleJulianDay/TclToSeconds（相对秒中转
//!   UTC 与 DST-hole 失效标记面）+ 两槽 lastTZOffsCache + lastBase；
//! * tclClockFmt.c 的 TclClockScan（格式 tokenizer + ScnS/E/O token 表
//!   + 解析 proc + 优先级合成）。
//!
//! 单源原则：所有机制落在这里一处，clock.rs 只保留命令装配/钩子链。

#![allow(non_upper_case_globals)]

use super::clock::{
    clock_gregorian_era_year_day, clock_is_greg_leap, clock_jd_from_monthday,
    clock_jd_from_weekday, clock_lookup_last_transition, clock_month_day,
    clock_weekday_on_or_before, clock_year_week_day, LocaleData, TzRes, TzRows,
};
use super::clock::{GREGORIAN_CHANGE_JDN, JDN_POSIX_EPOCH, SECONDS_PER_DAY};
use crate::error::Error;
use crate::interp::commands::clock::{ClockConfig, ClockDateFields};
use crate::interp::Interp;
use crate::value::Value;

// ── 常量（tclDate.h/tclClock.c）──────────────────────────────

pub(crate) const JDAY_1_JAN_1_CE_JULIAN: i64 = 1721424;
pub(crate) const JDAY_1_JAN_1_CE_GREGORIAN: i64 = 1721426;
pub(crate) const ONE_YEAR: i64 = 365;
/// TCL_MIN_SECONDS / TCL_MAX_SECONDS（tclDate.h）。
pub(crate) const TCL_MIN_SECONDS: i64 = -0x00F0000000000000;
pub(crate) const TCL_MAX_SECONDS: i64 = 0x00F0000000000000;
/// TCL_INV_SECONDS——DST-hole 失效标记（localSeconds）。
pub(crate) const TCL_INV_SECONDS: i64 = TCL_MIN_SECONDS - 1;
const JULIAN_SEC_POSIX_EPOCH: i64 = 210866803200; // JDAY_POSIX_EPOCH * 86400

/// CLF_* 位（DateInfo.flags/errFlags——tclDate.h enum DateInfoFlags）。
pub(crate) const CLF_OPTIONAL: i32 = 1 << 0;
pub(crate) const CLF_POSIXSEC: i32 = 1 << 1;
pub(crate) const CLF_LOCALSEC: i32 = 1 << 2;
pub(crate) const CLF_JULIANDAY: i32 = 1 << 3;
pub(crate) const CLF_TIME: i32 = 1 << 4;
pub(crate) const CLF_ZONE: i32 = 1 << 5;
pub(crate) const CLF_CENTURY: i32 = 1 << 6;
pub(crate) const CLF_DAYOFMONTH: i32 = 1 << 7;
pub(crate) const CLF_DAYOFYEAR: i32 = 1 << 8;
pub(crate) const CLF_MONTH: i32 = 1 << 9;
pub(crate) const CLF_YEAR: i32 = 1 << 10;
pub(crate) const CLF_DAYOFWEEK: i32 = 1 << 11;
pub(crate) const CLF_ISO8601YEAR: i32 = 1 << 12;
pub(crate) const CLF_ISO8601WEEK: i32 = 1 << 13;
pub(crate) const CLF_ISO8601CENTURY: i32 = 1 << 14;
pub(crate) const CLF_SIGNED: i32 = 1 << 15;
pub(crate) const CLF_HAVEDATE: i32 = CLF_DAYOFMONTH | CLF_MONTH | CLF_YEAR;
pub(crate) const CLF_DATE: i32 = CLF_JULIANDAY
    | CLF_DAYOFMONTH
    | CLF_DAYOFYEAR
    | CLF_MONTH
    | CLF_YEAR
    | CLF_ISO8601YEAR
    | CLF_DAYOFWEEK
    | CLF_ISO8601WEEK;
pub(crate) const CLF_RELCONV: i32 = 1 << 17;
pub(crate) const CLF_ORDINALMONTH: i32 = 1 << 18;
pub(crate) const CLF_TREK: i32 = 1 << 19;
pub(crate) const CLF_ASSEMBLE_DATE: i32 = 1 << 28;
pub(crate) const CLF_ASSEMBLE_JULIANDAY: i32 = 1 << 29;
pub(crate) const CLF_ASSEMBLE_SECONDS: i32 = 1 << 30;

/// DateInfo.date.flags 位（TclDateFieldsFlags）。
const CLF_BCE: i32 = 1 << 1;

/// opts->flags 位（ClockFmtScnCmdArgsFlags）。
const CLF_VALIDATE_S1: i32 = 1 << 0;
const CLF_VALIDATE_S2: i32 = 1 << 1;
pub(crate) const CLF_VALIDATE: i32 = CLF_VALIDATE_S1 | CLF_VALIDATE_S2;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Meridian {
    Am = 0,
    Pm = 1,
    #[default]
    Mer24 = 2,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum DstMode {
    On = 0,
    Off = 1,
    #[default]
    Maybe = 2,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum RelPtr {
    #[default]
    Seconds,
    Day,
    Month,
}

/// hath / daysInPriorMonths（tclClock.c:32-38）。
const HATH: [[i64; 12]; 2] = [
    [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31],
    [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31],
];
const DAYS_IN_PRIOR_MONTHS: [[i64; 13]; 2] = [
    [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334, 365],
    [0, 31, 60, 91, 121, 152, 182, 213, 244, 274, 305, 335, 366],
];

// ── DateInfo（tclDate.h DateInfo 对位）───────────────────────

#[derive(Default)]
pub(crate) struct DateInfo {
    /// 字节偏移（C 的 dateStart/dateInput/dateEnd——消息列号 = 字节位）。
    pub date_start: usize,
    pub date_input: usize,
    pub date_end: usize,
    pub date: ClockDateFields,
    pub flags: i32,
    pub err_flags: i32,
    pub meridian: Meridian,
    pub timezone: i64,
    pub dst_mode: DstMode,
    pub rel_month: i64,
    pub rel_day: i64,
    pub rel_seconds: i64,
    pub rel_pointer: RelPtr,
    pub month_ordinal_incr: i64,
    pub month_ordinal: i64,
    pub day_ordinal: i64,
    pub digit_count: i64,
    pub century: i64,
    /// yydate 的 flags 位（CLF_BCE——与 rtcl 布尔双写）。
    pub date_flags: i32,
    pub messages: String,
    pub separatrix: &'static str,
}

impl DateInfo {
    /// yyIncrFlags（tclGetDate.y:82-87）——重复 item 检出即 YYABORT。
    fn incr_flags(&mut self, f: i32) -> Result<(), ()> {
        self.err_flags |= self.flags & f;
        if self.err_flags != 0 {
            return Err(());
        }
        self.flags |= f;
        Ok(())
    }

    fn flag_rel(&mut self, f: i32) -> Result<(), ()> {
        self.incr_flags(f)?;
        self.flags |= CLF_RELCONV;
        Ok(())
    }

    fn ensure_digits(&self) -> Result<(), ()> {
        if self.digit_count == 4 || self.digit_count <= 2 {
            Ok(())
        } else {
            Err(())
        }
    }
}

fn year_is_leap(y: i64) -> bool {
    y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}

fn set_ymd(info: &mut DateInfo, y: i64, m: i64, d: i64) {
    info.date.year = y;
    info.date.month = m;
    info.date.day_of_month = d;
}

fn set_md(info: &mut DateInfo, m: i64, d: i64) {
    info.date.month = m;
    info.date.day_of_month = d;
}

fn set_hms(info: &mut DateInfo, h: i32, mi: i32, s: i64) {
    info.date.hour = h;
    info.date.minutes = mi;
    info.date.second_of_min = s;
}

fn set_compact_ymd(info: &mut DateInfo, v: i64) {
    set_ymd(info, v / 10000, (v % 10000) / 100, v % 100);
}

fn set_dow(info: &mut DateInfo, ordinal: i64, day_of_week: i64) {
    info.day_ordinal = ordinal;
    info.date.day_of_week = day_of_week;
}

fn negate_rels(info: &mut DateInfo) {
    info.rel_seconds *= -1;
    info.rel_month *= -1;
    info.rel_day *= -1;
}

/// 解析中止面（YYABORT / YYERROR / 语法错统一为 ParseOutcome）。
enum ParseOutcome {
    Ok,
    Abort,
}

/// TclDateerror（tclGetDate.y:719-743）：messages += separatrix +
/// "syntax error (characters a-b)"；separatrix 置 "\n"。
fn date_error(info: &mut DateInfo, first: i64, last: i64) {
    info.messages.push_str(info.separatrix);
    info.messages.push_str("syntax error (characters ");
    info.messages.push_str(&first.to_string());
    info.messages.push('-');
    info.messages.push_str(&last.to_string());
    info.messages.push(')');
    info.separatrix = "\n";
}

/// yylloc 的 last_column（yyparse 局部变量，初值 = yyloc_default
/// {1,1,1,1}；每次解析前由 engine 重置——溢出 tID/SP/前瞻路径不更新，
/// 残留值仅在单次解析内生效）。
static YY_LAST_COL: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1);

// ── 词法表（tclGetDate.y tables）─────────────────────────────

struct TableEnt {
    name: &'static str,
    typ: i32,
    val: i64,
}

#[derive(Default)]
struct LexTables {
    month_day: Vec<TableEnt>,
    units: Vec<TableEnt>,
    other: Vec<TableEnt>,
    timezone: Vec<TableEnt>,
    military: Vec<TableEnt>,
}

fn lex_tables() -> &'static LexTables {
    static TABLES: std::sync::OnceLock<LexTables> = std::sync::OnceLock::new();
    TABLES.get_or_init(|| {
        let mut t = LexTables::default();
        for line in include_str!("../../../data/clock_date_tables.txt").lines() {
            let mut it = line.split_whitespace();
            let (Some(kind), Some(name), Some(typ), Some(val)) =
                (it.next(), it.next(), it.next(), it.next())
            else {
                continue;
            };
            let ent = TableEnt {
                name,
                typ: typ.parse().unwrap_or(0),
                val: val.parse().unwrap_or(0),
            };
            match kind {
                "month_day" => t.month_day.push(ent),
                "units" => t.units.push(ent),
                "other" => t.other.push(ent),
                "timezone" => t.timezone.push(ent),
                "military" => t.military.push(ent),
                _ => {}
            }
        }
        t
    })
}

// ── token 编号（yytname 0..32；字符 token 26..32）────────────

const T_EOF: i32 = 0;
const T_INVALID: i32 = 2;
const T_DAYZONE: i32 = 5;
const T_ID: i32 = 6;
const T_MERIDIAN: i32 = 7;
const T_UNUMBER: i32 = 13;
const T_ZONE: i32 = 14;
const T_ZONEWO4: i32 = 15;
const T_ZONEWO2: i32 = 16;
const T_ISOBAS8: i32 = 19;
const T_ISOBAS6: i32 = 20;
const T_ISOBASL: i32 = 21;
const T_SP: i32 = 25;
const T_COLON: i32 = 26;
const T_COMMA: i32 = 27;
const T_MINUS: i32 = 28;
const T_SLASH: i32 = 29;
const T_UPPER_T: i32 = 30;
const T_DOT: i32 = 31;
const T_PLUS: i32 = 32;

/// YYTRANSLATE：字符 token 映射（其余 = 2 invalid）。
fn translate_char(c: u8) -> i32 {
    match c {
        b':' => T_COLON,
        b',' => T_COMMA,
        b'-' => T_MINUS,
        b'/' => T_SLASH,
        b'T' => T_UPPER_T,
        b'.' => T_DOT,
        b'+' => T_PLUS,
        _ => T_INVALID,
    }
}

#[inline]
fn is_digit(c: u8) -> bool {
    c.is_ascii_digit()
}
#[inline]
fn is_alpha(c: u8) -> bool {
    c.is_ascii_alphabetic()
}
/// TclIsSpaceProc / isspace（C.utf8 字节面）对位。
#[inline]
fn is_space_c(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

fn parse_dec(p: &[u8], sign: i32, max_digits: usize, min: i64, max: i64) -> Option<i64> {
    if p.len() > max_digits {
        return None;
    }
    if p.is_empty() {
        return Some(0);
    }
    let mag: u64 = std::str::from_utf8(p).ok()?.parse().ok()?;
    let signed: i128 = if sign >= 0 {
        mag as i128
    } else {
        -(mag as i128)
    };
    ((signed >= min as i128) && (signed <= max as i128)).then_some(signed as i64)
}

/// Clock_str2wideInt 直译（19 位域 + 正负边界）。
fn str_to_wide(p: &[u8], sign: i32) -> Option<i64> {
    parse_dec(p, sign, 19, i64::MIN, i64::MAX)
}

/// Clock_str2int（int 域 + 边界）。
fn str_to_int(p: &[u8], sign: i32) -> Option<i32> {
    parse_dec(p, sign, 10, i32::MIN as i64, i32::MAX as i64).map(|v| v as i32)
}

// ── lexer（tclGetDate.y TclDatelex 直译）─────────────────────

struct LexOut {
    tok: i32,
    /// Number 或 Meridian（按 tok 解释）。
    num: i64,
    first_col: i64,
    last_col: i64,
}

/// buff（词缓冲）——C 的 20 字节截断面。
const WORD_BUFF_MAX: usize = 19;

fn lookup_exact(rows: &[TableEnt], name: &[u8]) -> Option<(i32, i64)> {
    rows.iter()
        .find(|tp| tp.name.as_bytes() == name)
        .map(|tp| (tp.typ, tp.val))
}

fn lookup_word(word: &str) -> (i32, i64) {
    let tables = lex_tables();
    let lower = word.to_ascii_lowercase();
    let mut bp = lower.into_bytes();
    // am/pm（先于缩写处理——LookupWord :779-786）。
    if bp == b"am" || bp == b"a.m." {
        return (T_MERIDIAN, Meridian::Am as i64);
    }
    if bp == b"pm" || bp == b"p.m." {
        return (T_MERIDIAN, Meridian::Pm as i64);
    }
    let abbrev = if bp.len() == 3 {
        true
    } else if bp.len() == 4 && bp[3] == b'.' {
        bp.truncate(3);
        true
    } else {
        false
    };
    if abbrev {
        for tp in &tables.month_day {
            let nb = tp.name.as_bytes();
            if nb.len() >= 3 && bp[..3] == nb[..3] {
                return (tp.typ, tp.val);
            }
        }
    } else if let Some(r) = lookup_exact(&tables.month_day, &bp) {
        return r;
    }
    if let Some(r) =
        lookup_exact(&tables.timezone, &bp).or_else(|| lookup_exact(&tables.units, &bp))
    {
        return r;
    }
    // 剥复数 s 再试单位表（剥形**沿用**——"this" → "thi" 落 OtherTable
    // 不中 → tID，oracle 同形）。
    if bp.len() > 1 && bp.last() == Some(&b's') {
        bp.pop();
        if let Some(r) = lookup_exact(&tables.units, &bp) {
            return r;
        }
    }
    if let Some(r) = lookup_exact(&tables.other, &bp) {
        return r;
    }
    // 军事时区（单字母字母表——剥形后长度 1 亦可）。
    if bp.len() == 1 && bp[0] < 0x80 && is_alpha(bp[0]) {
        if let Some(r) = lookup_exact(&tables.military, &bp) {
            return r;
        }
    }
    // 剥句点再试时区表。
    let stripped: Vec<u8> = bp.iter().copied().filter(|&c| c != b'.').collect();
    if stripped.len() != bp.len() {
        if let Some(r) = lookup_exact(&tables.timezone, &stripped) {
            return r;
        }
    }
    (T_ID, 0)
}

/// TclDatelex 一枚举。列号语义照抄 C：first_column = lexer 进入位
///（空白跳过前）；last_column 仅在词/数字/单字符/EOF 路径覆写
///（SP/溢出 tID/TZ±offs 前瞻路径保留残留值）。
fn date_lex(info: &mut DateInfo, input: &[u8]) -> LexOut {
    let start_pos = info.date_start;
    let first_col = (info.date_input - start_pos) as i64;
    let mut out_num: i64 = 0;
    let mut out_tok: i32 = T_INVALID;
    let mut last_col_set: Option<i64> = None;
    let mut cur = info.date_input;
    let at = |p: usize| -> u8 {
        if p < input.len() {
            input[p]
        } else {
            0
        }
    };
    'outer: loop {
        if at(cur) != 0 && is_space_c(at(cur)) {
            while is_space_c(at(cur)) {
                cur += 1;
            }
            let c = at(cur);
            if c != 0 && !is_alpha(c) {
                out_tok = T_SP;
                break 'outer;
            }
        }
        let c = at(cur);
        if c == 0 {
            last_col_set = Some((cur - start_pos) as i64);
            out_tok = T_EOF;
            break 'outer;
        }
        if is_digit(c) {
            let mut p = cur + 1;
            while is_digit(at(p)) {
                p += 1;
            }
            let dc = p - cur;
            info.digit_count = dc as i64;
            if dc == 14 || dc == 12 {
                let Some(v) = str_to_wide(&input[cur..cur + 8], 1) else {
                    out_tok = T_ID;
                    break 'outer;
                };
                info.digit_count = 8;
                cur += 8;
                out_num = v;
                out_tok = T_ISOBASL;
                last_col_set = Some((cur - start_pos - 1) as i64);
                break 'outer;
            }
            let Some(v) = str_to_wide(&input[cur..p], 1) else {
                out_tok = T_ID;
                break 'outer;
            };
            cur = p;
            out_num = v;
            if dc == 8 || dc == 6 {
                out_tok = if dc == 8 { T_ISOBAS8 } else { T_ISOBAS6 };
                last_col_set = Some((cur - start_pos - 1) as i64);
                break 'outer;
            }
            while is_space_c(at(cur)) {
                cur += 1;
            }
            out_tok = T_UNUMBER;
            last_col_set = Some((p - start_pos - 1) as i64);
            break 'outer;
        }
        if (c & 0x80) == 0 && is_alpha(c) {
            let tok_start = cur;
            let mut w: Vec<u8> = Vec::new();
            let mut q = cur;
            loop {
                let wc = at(q);
                q += 1;
                if (wc & 0x80) == 0 && (is_alpha(wc) || wc == b'.') {
                    if w.len() < WORD_BUFF_MAX {
                        w.push(wc);
                    }
                } else {
                    break;
                }
            }
            cur = q - 1; // yyInput--（停在终止字符上）
            let s = String::from_utf8_lossy(&w).into_owned();
            let (t, v) = lookup_word(&s);
            out_num = v;
            out_tok = t;
            last_col_set = Some((cur - start_pos - 1) as i64);
            if t == T_ZONE || t == T_DAYZONE {
                let c0 = at(cur);
                if is_digit(c0) {
                    // literal not a TZ：回退为词首字符的单字符 token。
                    cur = tok_start;
                    let ch = at(cur);
                    cur += 1;
                    out_tok = translate_char(ch);
                    break 'outer;
                }
                let sign_here = (c0 == b'+' || c0 == b'-') && is_digit(at(cur + 1));
                if sign_here {
                    if !is_digit(at(cur + 2)) || !is_digit(at(cur + 3)) {
                        out_tok = T_ZONEWO2;
                        break 'outer;
                    }
                    if is_digit(at(cur + 4)) && !is_digit(at(cur + 5)) {
                        out_tok = T_ZONEWO4;
                        break 'outer;
                    }
                }
            }
            // bypass spaces after token（词尾终止符起——下一枚举的循环
            // 处理余下空白，SP token 由此只出现在单字符 token 后）。
            while is_space_c(at(cur)) {
                cur += 1;
            }
            break 'outer;
        }
        if c != b'(' {
            last_col_set = Some((cur - start_pos) as i64);
            cur += 1;
            out_tok = translate_char(c);
            break 'outer;
        }
        // 括号注释：消耗整个 (...)（含开括号），last_column 不更新。
        let mut count = 0i32;
        let mut eof_in_comment = false;
        loop {
            let cc = at(cur);
            cur += 1;
            if cc == 0 {
                last_col_set = Some((cur - start_pos - 1) as i64);
                out_tok = T_EOF;
                eof_in_comment = true;
                break;
            } else if cc == b'(' {
                count += 1;
            } else if cc == b')' {
                count -= 1;
            }
            if count == 0 {
                break;
            }
        }
        if eof_in_comment {
            break 'outer;
        }
        continue;
    }
    if let Some(lc) = last_col_set {
        YY_LAST_COL.store(lc, std::sync::atomic::Ordering::Relaxed);
    }
    let last = YY_LAST_COL.load(std::sync::atomic::Ordering::Relaxed);
    info.date_input = cur;
    LexOut {
        tok: out_tok,
        num: out_num,
        first_col,
        last_col: last,
    }
}
// bison 生成表（tclDate.c 逐值照抄——bison 3.x, YYLAST = 105,
// YYNSTATES = 107, YYNTOKENS = 33, YYNRULES = 76）。
#[derive(Default)]
struct YyTables {
    yypact: Vec<i16>,
    yydefact: Vec<i16>,
    yypgoto: Vec<i16>,
    yydefgoto: Vec<i16>,
    yytable: Vec<i16>,
    yycheck: Vec<i16>,
    yyr1: Vec<i16>,
    yyr2: Vec<i16>,
}

fn yy_tables() -> &'static YyTables {
    static TABLES: std::sync::OnceLock<YyTables> = std::sync::OnceLock::new();
    TABLES.get_or_init(|| {
        let mut t = YyTables::default();
        for line in include_str!("../../../data/clock_date_yy.txt").lines() {
            let mut it = line.split_whitespace();
            let Some(key) = it.next() else {
                continue;
            };
            let vals: Vec<i16> = it.map(|v| v.parse().unwrap_or(0)).collect();
            match key {
                "YYPACT" => t.yypact = vals,
                "YYDEFACT" => t.yydefact = vals,
                "yypgoto" => t.yypgoto = vals,
                "yydefgoto" => t.yydefgoto = vals,
                "yytable" => t.yytable = vals,
                "yycheck" => t.yycheck = vals,
                "yyr1" => t.yyr1 = vals,
                "YYR2" => t.yyr2 = vals,
                _ => {}
            }
        }
        t
    })
}

// ── LALR 解析器（yyparse 直译——无 error 产生式：语法错 = 一次性
//    yyerror + 全栈弹出 ABORT；YYERROR/YYABORT 静默中止）────────
// 规则号与 C case 对齐（rule 1 = $accept: spec $end）。

const YY_LAST: i32 = 105;
const YY_FINAL: i32 = 2;
const YYNTOKENS: i32 = 33;

fn yyparse(info: &mut DateInfo, input: &[u8]) -> ParseOutcome {
    let mut stack: Vec<i32> = vec![0];
    let mut vstack: Vec<i64> = vec![0];
    let mut lookahead: Option<LexOut> = None;
    let tab = yy_tables();

    macro_rules! enter_state {
        ($st:expr, $val:expr) => {{
            stack.push($st);
            vstack.push($val);
            if $st == YY_FINAL {
                return ParseOutcome::Ok;
            }
        }};
    }
    macro_rules! reduce {
        ($rule:expr) => {{
            match do_reduce(info, &mut stack, &mut vstack, $rule as usize, tab) {
                Ok(v) => {
                    let lhs = (tab.yyr1[$rule as usize] as i32) - YYNTOKENS;
                    let top = *stack.last().unwrap();
                    let i = tab.yypgoto[lhs as usize] as i32 + top;
                    let goto = if i >= 0 && i <= YY_LAST && tab.yycheck[i as usize] as i32 == top {
                        tab.yytable[i as usize] as i32
                    } else {
                        tab.yydefgoto[lhs as usize] as i32
                    };
                    enter_state!(goto, v);
                }
                Err(()) => return ParseOutcome::Abort,
            }
        }};
    }

    loop {
        let state = *stack.last().unwrap() as usize;
        let mut yyn = tab.yypact[state] as i32;
        if yyn != -35 {
            if lookahead.is_none() {
                lookahead = Some(date_lex(info, input));
            }
            let tok = lookahead.as_ref().unwrap().tok;
            let tok = if tok <= T_EOF { T_EOF } else { tok };
            yyn += tok;
            if yyn >= 0 && yyn <= YY_LAST && tab.yycheck[yyn as usize] as i32 == tok {
                let act = tab.yytable[yyn as usize] as i32;
                if act > 0 {
                    let l = lookahead.take().unwrap();
                    enter_state!(act, l.num);
                    continue;
                }
                reduce!((-act) as usize);
                continue;
            }
        }
        let r = tab.yydefact[state] as usize;
        if r == 0 {
            let l = lookahead.as_ref().unwrap();
            date_error(info, l.first_col, l.last_col);
            return ParseOutcome::Abort;
        }
        reduce!(r);
    }
}

/// 规则体（C case N 直译）——返回 $$（默认 $1）；Err = YYABORT/YYERROR。
fn do_reduce(
    info: &mut DateInfo,
    stack: &mut Vec<i32>,
    vstack: &mut Vec<i64>,
    rule: usize,
    tab: &YyTables,
) -> Result<i64, ()> {
    let len = tab.yyr2[rule] as usize;
    let n = vstack.len();
    let sv = |k: usize| -> i64 {
        debug_assert!(len == 0 || (k >= 1 && k <= len), "rule {} ${}", rule, k);
        vstack[n - len + (k - 1)]
    };
    let mut yyval: i64 = if len > 0 { vstack[n - len] } else { 0 };
    match rule {
        1 | 2 | 3 | 13 | 25 | 26 | 36 | 45 | 46 | 49 | 51 | 52 | 57 | 71 | 72 | 73 => {}
        4 => info.incr_flags(CLF_TIME)?,
        5 | 10 => info.incr_flags(CLF_ZONE)?,
        6 => info.incr_flags(CLF_HAVEDATE)?,
        7 => info.flag_rel(CLF_ORDINALMONTH)?,
        8 => info.flag_rel(CLF_DAYOFWEEK)?,
        9 => info.flags |= CLF_RELCONV,
        11 => info.incr_flags(CLF_TIME | CLF_HAVEDATE)?,
        12 => {
            info.incr_flags(CLF_TIME | CLF_HAVEDATE)?;
            info.flags |= CLF_TREK;
        }
        14 => set_hms(info, sv(1) as i32, sv(3) as i32, sv(5)),
        15 => set_hms(info, sv(1) as i32, sv(3) as i32, 0),
        16 => {
            set_hms(info, sv(1) as i32, 0, 0);
            info.meridian = mer_from(sv(2));
        }
        17 => info.meridian = mer_from(sv(2)),
        18 | 20 => {
            info.timezone = sv(1);
            info.dst_mode = DstMode::On;
        }
        19 => {
            info.timezone = sv(1);
            info.dst_mode = DstMode::Off;
        }
        21 | 22 => {
            let s = sv(2) as i32;
            let n3 = sv(3) as i32;
            let v = if rule == 21 {
                n3 % 100 + (n3 / 100) * 60
            } else {
                n3.wrapping_mul(60)
            };
            info.timezone = (sv(1) as i32).wrapping_sub(s.wrapping_mul(v)) as i64;
            info.dst_mode = DstMode::Off;
        }
        23 => info.ensure_digits()?,
        24 => {
            let v = sv(2) as i32;
            let off = if info.digit_count == 4 {
                v % 100 + (v / 100) * 60
            } else {
                v.wrapping_mul(60)
            };
            info.timezone = -(sv(1) as i32).wrapping_mul(off) as i64;
            info.dst_mode = DstMode::Off;
        }
        27 | 28 => set_dow(info, 1, sv(1)),
        29 => set_dow(info, sv(1), sv(2)),
        30 => set_dow(
            info,
            (sv(1) as i32).wrapping_mul(sv(3) as i32) as i64,
            sv(4),
        ),
        31 => set_dow(
            info,
            (sv(1) as i32).wrapping_mul(sv(2) as i32) as i64,
            sv(3),
        ),
        32 => set_dow(info, 2, sv(2)),
        33 => set_ymd(info, sv(1), sv(3), sv(5)),
        34 => set_md(info, sv(1), sv(3)),
        35 => set_ymd(info, sv(5), sv(1), sv(3)),
        37 => set_ymd(info, sv(5), sv(3), sv(1)),
        38 => set_md(info, sv(1), sv(2)),
        39 => set_ymd(info, sv(4), sv(1), sv(2)),
        40 => set_md(info, sv(2), sv(1)),
        41 => set_ymd(info, 1970, 1, 1),
        42 => set_ymd(info, sv(3), sv(2), sv(1)),
        43 => {
            info.month_ordinal_incr = 1;
            info.month_ordinal = sv(2);
        }
        44 => {
            info.month_ordinal_incr = sv(2);
            info.month_ordinal = sv(3);
        }
        47 | 48 => set_compact_ymd(info, sv(1)),
        50 => {
            let v = sv(1);
            set_hms(
                info,
                (v / 10000) as i32,
                ((v % 10000) / 100) as i32,
                v % 100,
            );
        }
        53 => {
            set_compact_ymd(info, sv(1));
            let t = sv(2);
            set_hms(
                info,
                (t / 10000) as i32,
                ((t % 10000) / 100) as i32,
                t % 100,
            );
        }
        54 => {
            if info.digit_count != 4 {
                return Err(());
            }
            set_compact_ymd(info, sv(1));
            let t = sv(2);
            set_hms(info, (t / 100) as i32, (t % 100) as i32, 0);
        }
        55 => {
            let n = sv(2);
            set_ymd(info, n / 1000 + 2323 - 377, 1, 1);
            let leap = year_is_leap(info.date.year) as i64;
            info.rel_day += ((n % 1000) * (365 + leap)) / 1000;
            info.rel_seconds += sv(4) * (144 * 60);
            info.flags |= CLF_RELCONV;
        }
        56 => negate_rels(info),
        58 => rel_add(info, sv(1) * sv(3) * sv(4)),
        59 => rel_add(info, sv(1) * sv(2) * sv(3)),
        60 => rel_add(info, sv(1) * sv(2)),
        61 => rel_add(info, sv(2)),
        62 => rel_add(info, sv(2) * sv(3)),
        63 => rel_add(info, sv(1)),
        64 => yyval = -1,
        65 => yyval = 1,
        66 | 69 => info.rel_pointer = RelPtr::Seconds,
        67 | 70 => {
            info.rel_pointer = RelPtr::Day;
            info.flags |= CLF_RELCONV;
        }
        68 => {
            info.rel_pointer = RelPtr::Month;
            info.flags |= CLF_RELCONV;
        }
        74 => {
            let v = sv(1);
            if (info.flags & (CLF_TIME | CLF_HAVEDATE | CLF_TREK)) == (CLF_TIME | CLF_HAVEDATE) {
                info.date.year = v;
            } else {
                info.incr_flags(CLF_TIME)?;
                if info.digit_count <= 2 {
                    set_hms(info, v as i32, 0, 0);
                } else {
                    set_hms(info, (v / 100) as i32, (v % 100) as i32, 0);
                }
                info.meridian = Meridian::Mer24;
            }
        }
        75 => yyval = Meridian::Mer24 as i64,
        76 => yyval = sv(1),
        _ => {}
    }
    if len > 0 {
        stack.truncate(stack.len() - len);
        vstack.truncate(vstack.len() - len);
    }
    Ok(yyval)
}

fn mer_from(v: i64) -> Meridian {
    match v {
        0 => Meridian::Am,
        1 => Meridian::Pm,
        _ => Meridian::Mer24,
    }
}

/// *yyRelPointer += v（宽域——YYSTYPE = Tcl_WideInt）。
fn rel_add(info: &mut DateInfo, v: i64) {
    match info.rel_pointer {
        RelPtr::Seconds => info.rel_seconds += v,
        RelPtr::Day => info.rel_day += v,
        RelPtr::Month => info.rel_month += v,
    }
}

// ── TclToSeconds（tclGetDate.y:745-761）──────────────────────

fn tcl_to_seconds(hours: i32, minutes: i32, seconds: i64, meridian: Meridian) -> i32 {
    match meridian {
        Meridian::Mer24 => (hours as i64 * 60 + minutes as i64) as i32 * 60 + seconds as i32,
        Meridian::Am => {
            ((((hours as i64 / 24) * 24 + (hours as i64 % 12)) * 60 + minutes as i64) * 60
                + seconds) as i32
        }
        Meridian::Pm => {
            ((((hours as i64 / 24) * 24 + (hours as i64 % 12) + 12) * 60 + minutes as i64) * 60
                + seconds) as i32
        }
    }
}

// ── 扫描换算缓存束（TzState——clock.rs 持有、扫描期间 take/put）──

/// lastBase 条目（tclClock.c dataPtr->lastBase 对位——同 tz 同秒免重
/// 查；免查即不触碰两槽缓存——DST 歧义序列的字节级关键）。
#[derive(Debug, Clone)]
pub(crate) struct TzStateLastBase {
    pub tz_key: String,
    pub seconds: i64,
    pub fields: ClockDateFields,
}

// ── 历法胶水（GetDateFields / ConvertLocalToUTC 对位——表/localtime/
//    GMT 三态 + 两槽 lastTZOffsCache）────────────────────────────

fn find_slot(state: &super::clock::TzState, tz_key: &str) -> Option<usize> {
    state
        .slots
        .iter()
        .position(|s| s.tz_key.as_deref() == Some(tz_key) && s.changeover == GREGORIAN_CHANGE_JDN)
}

#[allow(clippy::too_many_arguments)]
fn store_slot(
    state: &mut super::clock::TzState,
    hit: Option<usize>,
    tz_key: &str,
    local_seconds: i64,
    ranges: (i64, i64),
    tz_offset: i64,
    tz_name: &str,
) {
    match hit {
        Some(i) => {
            let slot = &mut state.slots[i];
            slot.tz_name = tz_name.to_string();
            slot.local_seconds = local_seconds;
            slot.ranges = ranges;
            slot.tz_offset = tz_offset;
        }
        None => {
            state.slots[1] = state.slots[0].clone();
            state.slots[0] = super::clock::TzCacheSlot {
                tz_key: Some(tz_key.to_string()),
                changeover: GREGORIAN_CHANGE_JDN,
                local_seconds,
                ranges,
                tz_offset,
                tz_name: tz_name.to_string(),
            };
        }
    }
}

/// TclConvertUTCToLocal 对位（UTC→local，两槽缓存读+写——结果与裸
/// 查表同值，缓存只影响 local→UTC 方向的槽内容）。
pub(crate) fn c_utc_to_local(
    seconds: i64,
    tz_key: &str,
    tzr: &TzRes,
    gmt_literal: bool,
    changeover: i64,
    _cfg: &ClockConfig,
    state: &mut super::clock::TzState,
) -> (i64, String) {
    let _ = changeover;
    if gmt_literal {
        return (0, "GMT".to_string());
    }
    for slot in state.slots.iter() {
        if slot.tz_key.as_deref() == Some(tz_key) && slot.changeover == GREGORIAN_CHANGE_JDN {
            if seconds >= slot.ranges.0 && seconds < slot.ranges.1 {
                return (slot.tz_offset, slot.tz_name.clone());
            }
        }
    }
    let (offset, name, ranges) = match tzr {
        TzRes::Utc => (0i64, "GMT".to_string(), (i64::MIN, i64::MAX)),
        TzRes::Table(rows) => match clock_lookup_last_transition(rows, seconds) {
            Some(idx) => {
                let start = rows[idx].0;
                let next = rows.get(idx + 1).map(|r| r.0).unwrap_or(i64::MAX);
                (rows[idx].1, rows[idx].2.clone(), (start, next))
            }
            None => (0i64, String::new(), (i64::MIN, i64::MAX)),
        },
        TzRes::LocaltimeC => {
            return match super::clock::local_offset_name(seconds) {
                Some((off, name)) => (off as i64, name),
                None => (0i64, "UTC".to_string()),
            };
        }
    };
    let hit = find_slot(state, tz_key);
    store_slot(state, hit, tz_key, seconds + offset, ranges, offset, &name);
    (offset, name)
}

fn fill_calendar(f: &mut ClockDateFields, changeover: i64) {
    clock_gregorian_era_year_day(f, changeover);
    clock_month_day(f);
    clock_year_week_day(f, changeover);
}

/// ClockGetDateFields 内核（tclClock.c:1540+）：seconds → 全字段。
pub(crate) fn c_get_date_fields(
    seconds: i64,
    tz_key: &str,
    tzr: &TzRes,
    gmt_literal: bool,
    changeover: i64,
    cfg: &ClockConfig,
    state: &mut super::clock::TzState,
) -> ClockDateFields {
    let (offset, name) = c_utc_to_local(seconds, tz_key, tzr, gmt_literal, changeover, cfg, state);
    let mut f = ClockDateFields {
        seconds,
        tz_offset: offset,
        tz_name: name,
        ..Default::default()
    };
    f.local_seconds = f.seconds + f.tz_offset;
    f.julian_day = f.local_seconds.div_euclid(SECONDS_PER_DAY) + JDN_POSIX_EPOCH;
    fill_calendar(&mut f, changeover);
    f
}

/// ConvertLocalToUTC（tclClock.c:1859-1946）：localSeconds → seconds。
/// 两槽缓存面（范围内秒 = 槽偏移直用；同 localSeconds 但越界 = DST
/// 歧义对侧 → localSeconds 失效标记）。
fn local_to_utc_table(rows: &TzRows, local_seconds: i64) -> (i64, String, (i64, i64)) {
    let mut have: Vec<(i64, String)> = Vec::new();
    let mut ranges = (i64::MIN, i64::MAX);
    let mut seconds = local_seconds;
    let mut final_idx = 0usize;
    loop {
        let Some(idx) = clock_lookup_last_transition(rows, seconds) else {
            break;
        };
        ranges = (
            rows[idx].0,
            rows.get(idx + 1).map(|r| r.0).unwrap_or(i64::MAX),
        );
        let offset = rows[idx].1;
        if let Some(pos) = have.iter().position(|o| o.0 == offset) {
            final_idx = pos;
            break;
        }
        if have.len() == 8 {
            final_idx = have.len() - 1;
            break;
        }
        have.push((offset, rows[idx].2.clone()));
        seconds = local_seconds - offset;
    }
    let (off, name) = have
        .get(final_idx)
        .cloned()
        .unwrap_or((0i64, String::new()));
    (off, name, ranges)
}

pub(crate) fn c_convert_local_to_utc(
    fields: &mut ClockDateFields,
    tz_key: &str,
    tzr: &TzRes,
    gmt_literal: bool,
    changeover: i64,
    _cfg: &ClockConfig,
    state: &mut super::clock::TzState,
) {
    let _ = changeover;
    if gmt_literal {
        fields.seconds = fields.local_seconds;
        fields.tz_offset = 0;
        return;
    }
    if let Some(slot) = state
        .slots
        .iter()
        .find(|s| s.tz_key.as_deref() == Some(tz_key) && s.changeover == GREGORIAN_CHANGE_JDN)
    {
        let seconds = fields.local_seconds - slot.tz_offset;
        let in_range = seconds >= slot.ranges.0 && seconds < slot.ranges.1;
        if in_range || fields.local_seconds == slot.local_seconds {
            fields.tz_offset = slot.tz_offset;
            fields.tz_name = slot.tz_name.clone();
            fields.seconds = seconds;
            if !in_range {
                fields.local_seconds = TCL_INV_SECONDS; // dstHole
            }
            return;
        }
    }
    let hit = find_slot(state, tz_key);
    match tzr {
        TzRes::Utc => {
            fields.seconds = fields.local_seconds;
            fields.tz_offset = 0;
        }
        TzRes::LocaltimeC => {
            let sod = fields.local_seconds.rem_euclid(SECONDS_PER_DAY);
            let jd = fields.local_seconds.div_euclid(SECONDS_PER_DAY) + JDN_POSIX_EPOCH;
            let mut tmp = ClockDateFields {
                julian_day: jd,
                ..Default::default()
            };
            clock_gregorian_era_year_day(&mut tmp, GREGORIAN_CHANGE_JDN);
            clock_month_day(&mut tmp);
            fields.seconds = super::clock::local_from_civil(
                tmp.year,
                tmp.month,
                tmp.day_of_month,
                (sod / 3600) % 24,
                (sod / 60) % 60,
                sod % 60,
            );
            fields.tz_offset = fields.seconds - fields.local_seconds;
        }
        TzRes::Table(rows) => {
            let (off, name, ranges) = local_to_utc_table(rows, fields.local_seconds);
            fields.tz_offset = off;
            fields.tz_name = name;
            fields.seconds = fields.local_seconds - off;
            if ranges.0 > fields.seconds || fields.seconds >= ranges.1 {
                fields.local_seconds = TCL_INV_SECONDS;
            }
            store_slot(
                state,
                hit,
                tz_key,
                fields.local_seconds,
                ranges,
                off,
                &fields.tz_name,
            );
        }
    }
}

/// ClockFormatNumericTimeZone（tclClock.c:4157-4180）：+hhmm(ss)。
pub(crate) fn format_numeric_tz(mut z: i64) -> String {
    let sign = if z < 0 {
        z = -z;
        '-'
    } else {
        '+'
    };
    let h = z / 3600;
    z %= 3600;
    let m = z / 60;
    z %= 60;
    if z != 0 {
        format!("{}{:02}{:02}{:02}", sign, h, m, z)
    } else {
        format!("{}{:02}{:02}", sign, h, m)
    }
}

// ── ClockValidDate（tclClock.c:4186-4367 直译——两阶段校验）──

pub(crate) const VALIDATE_S1: i32 = CLF_VALIDATE_S1;
pub(crate) const VALIDATE_S2: i32 = CLF_VALIDATE_S2;

struct ValidErr {
    msg: &'static str,
    code: &'static str,
}

fn set_verr(err: &mut Option<ValidErr>, msg: &'static str, code: &'static str) {
    *err = Some(ValidErr { msg, code });
}

fn clock_valid_date(
    interp: &mut Interp,
    info: &mut DateInfo,
    opts_flags: &mut i32,
    cfg: &ClockConfig,
    stage: i32,
    gmt_literal: bool,
) -> Result<(), Error> {
    let _ = gmt_literal;
    let mut err: Option<ValidErr> = None;
    let mut temp_cpy: Option<ClockDateFields> = None;
    let flags = info.flags;
    if (stage & VALIDATE_S1) != 0 && (*opts_flags & VALIDATE_S1) != 0 {
        *opts_flags &= !VALIDATE_S1;
        let fy = flags & (CLF_YEAR | CLF_ISO8601YEAR);
        if fy != 0 {
            if flags & CLF_ISO8601YEAR != 0
                && !(cfg.min_year..=cfg.max_year).contains(&info.date.iso8601_year)
            {
                set_verr(&mut err, "invalid iso year", "iso year");
            }
            if err.is_none() {
                if flags & CLF_YEAR != 0 {
                    if !(cfg.min_year..=cfg.max_year).contains(&info.date.year) {
                        set_verr(&mut err, "invalid year", "year");
                    }
                } else if flags & CLF_ISO8601YEAR != 0 {
                    info.date.year = info.date.iso8601_year;
                }
            }
            if err.is_none()
                && fy == (CLF_ISO8601YEAR | CLF_YEAR)
                && info.date.year != info.date.iso8601_year
            {
                set_verr(&mut err, "ambiguous year", "year");
            }
        }
        if err.is_none() && flags & CLF_MONTH != 0 && !(1..=12).contains(&info.date.month) {
            set_verr(&mut err, "invalid month", "month");
        }
        if err.is_none() && flags & CLF_ASSEMBLE_JULIANDAY != 0 {
            clock_assemble_julian_day(info);
            info.flags &= !CLF_ASSEMBLE_JULIANDAY;
        }
        if err.is_none() && flags & (CLF_DAYOFMONTH | CLF_DAYOFWEEK) != 0 {
            let bad = !(1..=31).contains(&info.date.day_of_month)
                || (flags & CLF_MONTH != 0
                    && info.date.day_of_month
                        > HATH[clock_is_greg_leap(&info.date) as usize]
                            [(info.date.month - 1) as usize]);
            if bad {
                set_verr(&mut err, "invalid day", "day");
            }
        }
        if err.is_none() && flags & CLF_DAYOFYEAR != 0 {
            let lim = DAYS_IN_PRIOR_MONTHS[clock_is_greg_leap(&info.date) as usize][12];
            if !(1..=lim).contains(&info.date.day_of_year) {
                set_verr(&mut err, "invalid day of year", "day of year");
            }
        }
        if err.is_none()
            && flags & (CLF_DAYOFYEAR | CLF_DAYOFMONTH | CLF_MONTH)
                == (CLF_DAYOFYEAR | CLF_DAYOFMONTH | CLF_MONTH)
        {
            let mut check = info.date.clone();
            temp_cpy = Some(info.date.clone());
            tcl_jd_from_era_year_day(&mut check, GREGORIAN_CHANGE_JDN);
            if check.julian_day != info.date.julian_day {
                set_verr(&mut err, "ambiguous day", "day");
            }
        }
        if err.is_none() && flags & CLF_TIME != 0 {
            let max_h = if info.meridian == Meridian::Mer24 {
                23
            } else {
                12
            };
            if info.date.hour < 0 || info.date.hour > max_h {
                if info.meridian == Meridian::Mer24 && info.date.hour == 24 {
                    if info.date.minutes != 0 || info.date.second_of_min != 0 {
                        set_verr(&mut err, "invalid time", "time");
                    } else if flags & CLF_DAYOFWEEK != 0 {
                        info.date.day_of_week += 1;
                        if info.date.day_of_week > 7 {
                            info.date.day_of_week = 1;
                        }
                    }
                } else {
                    set_verr(&mut err, "invalid time (hour)", "hour");
                }
            }
            if err.is_none() && !(0..=59).contains(&info.date.minutes) {
                set_verr(&mut err, "invalid time (minutes)", "minutes");
            }
            if err.is_none()
                && (!(0..=59).contains(&info.date.second_of_min) || info.date.second_of_day <= -1)
            {
                set_verr(&mut err, "invalid time", "seconds");
            }
        }
        if err.is_none() && ((stage & VALIDATE_S2) == 0 || (*opts_flags & VALIDATE_S2) == 0) {
            return Ok(());
        }
    }
    *opts_flags &= !VALIDATE_S2;
    if flags & CLF_TIME != 0 && info.date.local_seconds == TCL_INV_SECONDS {
        set_verr(
            &mut err,
            "invalid time (does not exist in this time-zone)",
            "out-of-time",
        );
    }
    if err.is_none() && flags & CLF_DAYOFWEEK != 0 {
        let mut temp = temp_cpy.take().unwrap_or_else(|| info.date.clone());
        clock_year_week_day(&mut temp, GREGORIAN_CHANGE_JDN);
        if temp.day_of_week != info.date.day_of_week {
            set_verr(&mut err, "invalid day of week", "day of week");
        }
    }
    let Some(e) = err else {
        return Ok(());
    };
    set_ec_elems(interp, &["CLOCK", "invInpStr", e.code]);
    Err(Error::Msg(format!(
        "unable to convert input string: {}",
        e.msg
    )))
}

/// TclGetJulianDayFromEraYearDay（tclClock.c:2902-2937）。
fn tcl_jd_from_era_year_day(fields: &mut ClockDateFields, changeover: i64) {
    let year = if fields.bce {
        1 - fields.year
    } else {
        fields.year
    };
    let ym1 = year - 1;
    fields.bgreg = false;
    fields.julian_day =
        JDAY_1_JAN_1_CE_GREGORIAN - 1 + fields.day_of_year + ONE_YEAR * ym1 + ym1 / 4 - ym1 / 100
            + ym1 / 400;
    if fields.julian_day < changeover {
        fields.bgreg = true;
        fields.julian_day =
            JDAY_1_JAN_1_CE_JULIAN - 1 + fields.day_of_year + ONE_YEAR * ym1 + ym1 / 4;
    }
}

/// ClockAssembleJulianDay（tclClock.c:3743-3760）。
fn clock_assemble_julian_day(info: &mut DateInfo) {
    if (info.flags & CLF_ISO8601WEEK) != 0 {
        clock_jd_from_weekday(&mut info.date, GREGORIAN_CHANGE_JDN);
    } else if (info.flags & CLF_DAYOFYEAR) == 0
        || (info.flags & (CLF_DAYOFMONTH | CLF_MONTH)) == (CLF_DAYOFMONTH | CLF_MONTH)
    {
        clock_jd_from_monthday(&mut info.date, GREGORIAN_CHANGE_JDN);
    } else {
        tcl_jd_from_era_year_day(&mut info.date, GREGORIAN_CHANGE_JDN);
    }
    info.flags |= CLF_ASSEMBLE_SECONDS;
}

// ── 扫描参数面（ClockFmtScnCmdArgs 对位）─────────────────────

pub(crate) struct ScanOpts {
    pub base_val: i64,
    pub flags: i32,
}

/// 扫描引擎结果面。
pub(crate) enum ScanEngineFail {
    Mismatch,
    TooLarge,
    Propagate(Error),
}

// ── ClockScanCommit（tclClock.c:3789-3846 直译）──────────────

#[allow(clippy::too_many_arguments)]
fn clock_scan_commit(
    interp: &mut Interp,
    info: &mut DateInfo,
    _opts: &ScanOpts,
    opts_flags: &mut i32,
    tzr: &TzRes,
    tz_key: &str,
    gmt_literal: bool,
    cfg: &ClockConfig,
    state: &mut super::clock::TzState,
) -> Result<(), ScanEngineFail> {
    if (*opts_flags & VALIDATE_S1) != 0 && (info.flags & (CLF_ASSEMBLE_SECONDS | CLF_LOCALSEC)) != 0
    {
        clock_valid_date(interp, info, opts_flags, cfg, VALIDATE_S1, gmt_literal)
            .map_err(ScanEngineFail::Propagate)?;
    }
    if (info.flags & CLF_ASSEMBLE_JULIANDAY) != 0 {
        clock_assemble_julian_day(info);
        info.flags &= !CLF_ASSEMBLE_JULIANDAY;
    }
    if (info.flags & CLF_JULIANDAY) != 0 {
        let cur_jdn = info.date.julian_day as f64
            + ((info.date.second_of_day as f64) - SECONDS_PER_DAY as f64 / 2.0)
                / SECONDS_PER_DAY as f64;
        if cur_jdn > cfg.max_jdn {
            set_ec_elems(interp, &["CLOCK", "dateTooLarge"]);
            return Err(ScanEngineFail::Propagate(Error::Msg(
                "requested date too large to represent".to_string(),
            )));
        }
    }
    if info.date.second_of_day >= SECONDS_PER_DAY {
        info.date.julian_day += info.date.second_of_day / SECONDS_PER_DAY;
        info.date.second_of_day %= SECONDS_PER_DAY;
    }
    if (info.flags & CLF_ASSEMBLE_SECONDS) != 0 {
        info.date.local_seconds = -JULIAN_SEC_POSIX_EPOCH
            + SECONDS_PER_DAY * info.date.julian_day
            + info.date.second_of_day;
    }
    if (info.flags & (CLF_ASSEMBLE_SECONDS | CLF_LOCALSEC)) != 0 {
        c_convert_local_to_utc(
            &mut info.date,
            tz_key,
            tzr,
            gmt_literal,
            GREGORIAN_CHANGE_JDN,
            cfg,
            state,
        );
    }
    info.date.seconds += info.rel_seconds;
    Ok(())
}

// ── ClockCalcRelTime（tclClock.c:4227-4383 直译）─────────────

#[allow(clippy::too_many_arguments)]
fn clock_calc_rel_time(
    interp: &mut Interp,
    info: &mut DateInfo,
    opts: &ScanOpts,
    opts_flags: &mut i32,
    tzr: &TzRes,
    tz_key: &str,
    gmt_literal: bool,
    cfg: &ClockConfig,
    state: &mut super::clock::TzState,
) -> Result<(), ScanEngineFail> {
    let prev_day_of_week = info.date.day_of_week;
    loop {
        if info.rel_month != 0 {
            if (info.flags & CLF_ASSEMBLE_DATE) != 0 {
                fill_calendar(&mut info.date, GREGORIAN_CHANGE_JDN);
                info.flags &= !CLF_ASSEMBLE_DATE;
            }
            let ym = info.date.month + info.rel_month - 1;
            let year = info.date.year + ym.div_euclid(12);
            let m = ym.rem_euclid(12);
            info.date.month = m + 1;
            info.date.year = year;
            let h = HATH[clock_is_greg_leap(&info.date) as usize][m as usize];
            if info.date.day_of_month > h {
                info.date.day_of_month = h;
            }
            info.flags |= CLF_ASSEMBLE_JULIANDAY | CLF_ASSEMBLE_SECONDS;
            info.rel_month = 0;
        }
        if info.rel_day != 0 {
            if (info.flags & CLF_ASSEMBLE_JULIANDAY) != 0 {
                clock_jd_from_monthday(&mut info.date, GREGORIAN_CHANGE_JDN);
                info.flags &= !CLF_ASSEMBLE_JULIANDAY;
            }
            info.date.julian_day += info.rel_day;
            info.flags |= CLF_ASSEMBLE_DATE | CLF_ASSEMBLE_SECONDS;
            info.rel_day = 0;
        }
        if (info.flags & CLF_ORDINALMONTH) != 0 {
            if (info.flags & CLF_ASSEMBLE_DATE) != 0 {
                fill_calendar(&mut info.date, GREGORIAN_CHANGE_JDN);
                info.flags &= !CLF_ASSEMBLE_DATE;
            }
            let mut incr = info.month_ordinal_incr;
            let month_diff;
            if incr > 0 {
                let mut d = info.month_ordinal - info.date.month;
                if d <= 0 {
                    d += 12;
                }
                month_diff = d;
                incr -= 1;
            } else {
                let mut d = info.month_ordinal - info.date.month;
                if d >= 0 {
                    d -= 12;
                }
                month_diff = d;
                incr += 1;
            }
            info.date.year += incr;
            info.rel_month += month_diff;
            info.flags &= !CLF_ORDINALMONTH;
            info.flags |= CLF_ASSEMBLE_JULIANDAY | CLF_ASSEMBLE_SECONDS;
            continue;
        }
        if (info.flags & (CLF_DAYOFWEEK | CLF_HAVEDATE)) == CLF_DAYOFWEEK {
            info.date.day_of_week = prev_day_of_week;
            if (info.flags & CLF_ASSEMBLE_JULIANDAY) != 0 {
                clock_jd_from_monthday(&mut info.date, GREGORIAN_CHANGE_JDN);
                info.flags &= !CLF_ASSEMBLE_JULIANDAY;
            }
            info.date.bce = false;
            let jd = info.date.julian_day;
            info.date.julian_day =
                clock_weekday_on_or_before(info.date.day_of_week, jd + 6) + 7 * info.day_ordinal;
            if info.day_ordinal > 0 {
                info.date.julian_day -= 7;
            }
            info.flags |= CLF_ASSEMBLE_DATE | CLF_ASSEMBLE_SECONDS;
        }
        if info.rel_seconds != 0 {
            if !gmt_literal {
                // 非 GMT 面：中转 UTC（commit → 秒加 → GetDateFields 回）。
                clock_scan_commit(
                    interp,
                    info,
                    opts,
                    opts_flags,
                    tzr,
                    tz_key,
                    gmt_literal,
                    cfg,
                    state,
                )?;
                info.rel_seconds = 0;
                let f = c_get_date_fields(
                    info.date.seconds,
                    tz_key,
                    tzr,
                    gmt_literal,
                    GREGORIAN_CHANGE_JDN,
                    cfg,
                    state,
                );
                let local = f.local_seconds;
                let tz_offset = f.tz_offset;
                let tz_name = f.tz_name;
                let mut nf = ClockDateFields {
                    seconds: info.date.seconds,
                    tz_offset,
                    tz_name,
                    ..Default::default()
                };
                nf.local_seconds = local;
                nf.julian_day = nf.local_seconds.div_euclid(SECONDS_PER_DAY) + JDN_POSIX_EPOCH;
                fill_calendar(&mut nf, GREGORIAN_CHANGE_JDN);
                nf.hour = info.date.hour;
                nf.minutes = info.date.minutes;
                nf.second_of_min = info.date.second_of_min;
                info.date = nf;
                info.date.second_of_day = local.rem_euclid(SECONDS_PER_DAY);
                info.date.day_of_week = prev_day_of_week;
            } else {
                // GMT 面：跨日进位环；未跨日保留 rel_seconds（commit 里
                // 按 UTC 直加——C 同形，yySecondOfDay 不在此更新）。
                let new_secs = info.date.second_of_day + info.rel_seconds;
                if new_secs / SECONDS_PER_DAY != info.date.second_of_day / SECONDS_PER_DAY {
                    info.rel_day += new_secs / SECONDS_PER_DAY;
                    info.date.second_of_day = 0;
                    let ns = new_secs % SECONDS_PER_DAY;
                    info.rel_seconds = ns;
                    if ns < 0 {
                        info.rel_seconds = ns + SECONDS_PER_DAY;
                        info.rel_day -= 1;
                    }
                    continue;
                }
            }
        }
        break;
    }
    Ok(())
}

// ── ClockFreeScan（tclClock.c:4065-4166 直译）+ TclClockFreeScan
//    （tclGetDate.y:1021-1089——MULTIPLE/PARSE 错误面）──────────

/// errorCode 逐元素列表面（oracle Tcl_SetErrorCode 的列表语义——词含
/// 空格时 list 渲染自动加花括号，字节级对齐）。
pub(crate) fn set_ec_elems(interp: &mut Interp, elems: &[&str]) {
    let vs: Vec<Value> = elems.iter().map(|e| Value::from_str(e)).collect();
    interp.global_insert("errorCode".to_string(), Value::from_list(&vs));
    interp.error_state.set_err_code_raised(true);
}

fn init_scan_base(
    info: &mut DateInfo,
    opts: &ScanOpts,
    tzr0: &TzRes,
    tz_key0: &str,
    gmt_literal0: bool,
    cfg: &ClockConfig,
    state: &mut super::clock::TzState,
) {
    let localtime = matches!(tzr0, TzRes::LocaltimeC);
    let base_hit = !localtime
        && state
            .last_base
            .as_ref()
            .map(|b| b.tz_key == tz_key0 && b.seconds == opts.base_val)
            .unwrap_or(false);
    if base_hit {
        info.date = state.last_base.as_ref().unwrap().fields.clone();
    } else {
        info.date = c_get_date_fields(
            opts.base_val,
            tz_key0,
            tzr0,
            gmt_literal0,
            GREGORIAN_CHANGE_JDN,
            cfg,
            state,
        );
        if !localtime {
            state.last_base = Some(TzStateLastBase {
                tz_key: tz_key0.to_string(),
                seconds: opts.base_val,
                fields: info.date.clone(),
            });
        }
    }
    info.date.second_of_day = info.date.local_seconds.rem_euclid(SECONDS_PER_DAY);
    info.date.hour = 0;
    info.date.minutes = 0;
    info.date.second_of_min = 0;
    info.meridian = Meridian::Mer24;
}

/// 自由格式扫描总入口。
#[allow(clippy::too_many_arguments)]
pub(crate) fn engine_free_scan(
    interp: &mut Interp,
    input: &str,
    opts: &ScanOpts,
    tzr0: &TzRes,
    tz_key0: &str,
    gmt_literal0: bool,
    cfg: &ClockConfig,
    state: &mut super::clock::TzState,
) -> Result<i64, ScanEngineFail> {
    let mut info = DateInfo::default();
    init_scan_base(&mut info, opts, tzr0, tz_key0, gmt_literal0, cfg, state);

    let mut tzr = tzr0.clone();
    let mut tz_key = tz_key0.to_string();
    let mut gmt_literal = gmt_literal0;

    let input_b = input.as_bytes();
    info.date_start = 0;
    info.date_end = input_b.len();
    info.date_input = 0;
    while info.date_input < input_b.len() && is_space_c(input_b[info.date_input]) {
        info.date_input += 1;
    }
    info.dst_mode = DstMode::Maybe;
    info.separatrix = "";
    // yylloc 每解析重置 {1,1,1,1}。
    YY_LAST_COL.store(1, std::sync::atomic::Ordering::Relaxed);

    if let ParseOutcome::Abort = yyparse(&mut info, input_b) {
        let msg = [
            (CLF_HAVEDATE, "more than one date in string"),
            (CLF_TIME, "more than one time of day in string"),
            (CLF_ZONE, "more than one time zone in string"),
            (CLF_DAYOFWEEK, "more than one weekday in string"),
            (CLF_ORDINALMONTH, "more than one ordinal month in string"),
        ]
        .iter()
        .find(|(f, _)| (info.err_flags & f) != 0)
        .map(|(_, m)| *m);
        let tail = match msg {
            Some(m) => {
                set_ec_elems(interp, &["TCL", "VALUE", "DATE", "MULTIPLE"]);
                m.to_string()
            }
            None => {
                set_ec_elems(interp, &["TCL", "VALUE", "DATE", "PARSE"]);
                info.messages.clone()
            }
        };
        return Err(ScanEngineFail::Propagate(Error::Msg(format!(
            "unable to convert date-time string \"{}\": {}",
            input, tail
        ))));
    }

    // CLF_YEAR → 世纪窗。
    if (info.flags & CLF_YEAR) != 0 {
        if info.date.year < 100 {
            if info.date.year >= cfg.century_switch {
                info.date.year -= 100;
            }
            info.date.year += cfg.year_century;
        }
        info.date.bce = false;
        info.date_flags &= !CLF_BCE;
        info.flags |= CLF_ASSEMBLE_JULIANDAY | CLF_ASSEMBLE_SECONDS;
    }
    // CLF_ZONE → 数值时区串（无冒号）或 GMT 字面。
    if (info.flags & CLF_ZONE) != 0 {
        if info.timezone != 0 || info.dst_mode == DstMode::On {
            let min_east = -(info.timezone as i64);
            let dst_flag = 1 - (info.dst_mode as i64);
            let zs = format_numeric_tz(60 * min_east + 3600 * dst_flag);
            match setup_zone(interp, &zs) {
                Ok((t, k)) => {
                    tzr = t;
                    tz_key = k;
                }
                Err(e) => return Err(ScanEngineFail::Propagate(e)),
            };
            gmt_literal = false;
        } else {
            tzr = TzRes::Utc;
            tz_key = ":GMT".to_string();
            gmt_literal = true;
        }
        info.flags |= CLF_ASSEMBLE_SECONDS;
    }
    // stage-1 校验（先于相对量混合——free scan 专属次序）。
    let mut opts_flags = opts.flags;
    if (opts.flags & CLF_VALIDATE) != 0 {
        clock_valid_date(
            interp,
            &mut info,
            &mut opts_flags,
            cfg,
            VALIDATE_S1,
            gmt_literal,
        )
        .map_err(ScanEngineFail::Propagate)?;
    }
    if (info.flags & (CLF_TIME | CLF_HAVEDATE)) == CLF_HAVEDATE {
        info.date.second_of_day = 0;
        info.flags |= CLF_ASSEMBLE_SECONDS;
    } else if (info.flags & CLF_TIME) != 0 {
        info.date.second_of_day = tcl_to_seconds(
            info.date.hour,
            info.date.minutes,
            info.date.second_of_min,
            info.meridian,
        ) as i64;
        info.flags |= CLF_ASSEMBLE_SECONDS;
    } else if (info.flags & (CLF_DAYOFWEEK | CLF_HAVEDATE)) == CLF_DAYOFWEEK
        || (info.flags & CLF_ORDINALMONTH) != 0
        || ((info.flags & CLF_RELCONV) != 0 && (info.rel_month != 0 || info.rel_day != 0))
    {
        info.date.second_of_day = 0;
        info.flags |= CLF_ASSEMBLE_SECONDS;
    } else {
        info.date.second_of_day = info.date.local_seconds % SECONDS_PER_DAY;
        if info.date.second_of_day < 0 {
            info.date.second_of_day += SECONDS_PER_DAY;
        }
    }
    if (info.flags & CLF_RELCONV) != 0 {
        clock_calc_rel_time(
            interp,
            &mut info,
            opts,
            &mut opts_flags,
            &tzr,
            &tz_key,
            gmt_literal,
            cfg,
            state,
        )?;
    }
    clock_scan_commit(
        interp,
        &mut info,
        opts,
        &mut opts_flags,
        &tzr,
        &tz_key,
        gmt_literal,
        cfg,
        state,
    )?;
    if (opts.flags & CLF_VALIDATE) != 0 {
        clock_valid_date(
            interp,
            &mut info,
            &mut opts_flags,
            cfg,
            CLF_VALIDATE,
            gmt_literal,
        )
        .map_err(ScanEngineFail::Propagate)?;
    }
    Ok(info.date.seconds)
}

/// SetupTimeZone 钩子装载（名字原样——TZData 键 = 输入名；归一键 =
/// 输入名）。
fn setup_zone(interp: &mut Interp, name: &str) -> Result<(TzRes, String), Error> {
    interp.eval(&format!(
        "::tcl::clock::SetupTimeZone {}",
        crate::value::tcl_quote(name)
    ))?;
    let rows = super::clock::tz_table(interp, name.trim_start_matches(':'));
    Ok((
        if rows.is_empty() {
            TzRes::LocaltimeC
        } else {
            TzRes::Table(rows)
        },
        name.to_string(),
    ))
}

// ── TclClockScan（tclClockFmt.c 格式化扫描引擎直译）──────────

/// 字段落点。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FieldOff {
    DayOfMonth,
    Month,
    Year,
    Hour,
    Minutes,
    SecondOfMin,
    JulianDay,
    DayOfYear,
    DateCentury,
    Iso8601Year,
    Iso8601Week,
    Seconds,
    LocalSeconds,
    None,
}

/// 解析 proc 种类。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ParserKind {
    Month,
    DayOfWeek,
    AmPm,
    TimeZone,
    StarDate,
    LocaleERA,
    Jdn,
    ListMatcher,
}

/// token 种类（CTOKT_*）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TokType {
    Int,
    Wide,
    Parser,
    Space,
    Word,
    Char,
}

struct ScnTok {
    typ: TokType,
    flags: i32,
    min_size: usize,
    max_size: usize,
    offs: FieldOff,
    parser: ParserKind,
    ch: u8,
    word: (usize, usize),
    look_ah_min: usize,
    look_ah_max: usize,
    look_ah_tok: usize,
    end_distance: usize,
}

impl ScnTok {
    fn new(
        typ: TokType,
        flags: i32,
        min_size: usize,
        max_size: usize,
        offs: FieldOff,
        parser: ParserKind,
        ch: u8,
    ) -> Self {
        ScnTok {
            typ,
            flags,
            min_size,
            max_size,
            offs,
            parser,
            ch,
            word: (0, 0),
            look_ah_min: 0,
            look_ah_max: 0,
            look_ah_tok: 0,
            end_distance: 0,
        }
    }
}

macro_rules! scn_row {
    ($typ:ident, $flags:expr, $min:expr, $max:expr, $offs:ident, $parser:ident, $ch:expr) => {
        ScnTok::new(
            TokType::$typ,
            $flags,
            $min,
            $max,
            FieldOff::$offs,
            ParserKind::$parser,
            $ch,
        )
    };
}

macro_rules! int_row {
    ($flags:expr, $min:expr, $max:expr, $offs:ident) => {
        scn_row!(Int, $flags, $min, $max, $offs, Month, 0)
    };
}

macro_rules! wide_row {
    ($flags:expr, $min:expr, $max:expr, $offs:ident) => {
        scn_row!(Wide, $flags, $min, $max, $offs, Month, 0)
    };
}

macro_rules! parser_row {
    ($flags:expr, $offs:ident, $parser:ident) => {
        scn_row!(Parser, $flags, 0, 0xffff, $offs, $parser, 0)
    };
}

fn st_table(spec: u8) -> Option<ScnTok> {
    let spec = match spec {
        b'e' => b'd',
        b'N' => b'm',
        b'B' | b'h' => b'b',
        b'k' | b'I' | b'l' => b'H',
        b'P' => b'p',
        b'A' | b'u' | b'w' => b'a',
        b'Z' => b'z',
        b'W' => b'U',
        other => other,
    };
    Some(match spec {
        b'd' => int_row!(CLF_DAYOFMONTH, 1, 2, DayOfMonth),
        b'm' => int_row!(CLF_MONTH, 1, 2, Month),
        b'b' => parser_row!(CLF_MONTH, None, Month),
        b'y' => int_row!(CLF_YEAR, 1, 2, Year),
        b'Y' => int_row!(CLF_YEAR | CLF_CENTURY, 4, 4, Year),
        b'H' => int_row!(CLF_TIME, 1, 2, Hour),
        b'M' => int_row!(CLF_TIME, 1, 2, Minutes),
        b'S' => int_row!(CLF_TIME, 1, 2, SecondOfMin),
        b'p' => parser_row!(0, None, AmPm),
        b'J' => wide_row!(CLF_JULIANDAY | CLF_SIGNED, 1, 0xffff, JulianDay),
        b'j' => int_row!(CLF_DAYOFYEAR, 1, 3, DayOfYear),
        b'C' => int_row!(CLF_CENTURY | CLF_ISO8601CENTURY, 1, 2, DateCentury),
        b'g' => int_row!(CLF_ISO8601YEAR, 2, 2, Iso8601Year),
        b'G' => int_row!(CLF_ISO8601YEAR | CLF_ISO8601CENTURY, 4, 4, Iso8601Year),
        b'V' => int_row!(CLF_ISO8601WEEK, 1, 2, Iso8601Week),
        b'a' => parser_row!(CLF_DAYOFWEEK, None, DayOfWeek),
        b'z' => parser_row!(CLF_OPTIONAL, None, TimeZone),
        b'U' => int_row!(CLF_OPTIONAL, 1, 2, None),
        b's' => wide_row!(CLF_POSIXSEC | CLF_SIGNED, 1, 0xffff, Seconds),
        b'n' => scn_row!(Char, 0, 1, 1, None, Month, b'\n'),
        b't' => scn_row!(Char, 0, 1, 1, None, Month, b'\t'),
        b'Q' => scn_row!(Parser, CLF_LOCALSEC, 16, 30, None, StarDate, 0),
        _ => return None,
    })
}

fn et_table(spec: u8) -> Option<ScnTok> {
    Some(match spec {
        b'E' => scn_row!(Parser, 0, 0, 0xffff, Year, LocaleERA, spec),
        b'J' | b'j' => scn_row!(
            Parser,
            CLF_JULIANDAY | CLF_SIGNED,
            1,
            0xffff,
            None,
            Jdn,
            spec
        ),
        b'y' => scn_row!(Parser, 0, 0, 0xffff, None, ListMatcher, spec),
        b's' => scn_row!(
            Wide,
            CLF_LOCALSEC | CLF_SIGNED,
            1,
            0xffff,
            LocalSeconds,
            Month,
            spec
        ),
        _ => return None,
    })
}

fn ot_table(spec: u8) -> Option<ScnTok> {
    let spec = match spec {
        b'e' => b'd',
        b'k' => b'H',
        b'I' => b'H',
        b'l' => b'H',
        b'w' => b'u',
        other => other,
    };
    let (flags, offs) = match spec {
        b'd' => (CLF_DAYOFMONTH, FieldOff::DayOfMonth),
        b'm' => (CLF_MONTH, FieldOff::Month),
        b'y' => (CLF_YEAR, FieldOff::Year),
        b'H' => (CLF_TIME, FieldOff::Hour),
        b'M' => (CLF_TIME, FieldOff::Minutes),
        b'S' => (CLF_TIME, FieldOff::SecondOfMin),
        b'u' => (CLF_DAYOFWEEK, FieldOff::None),
        _ => return None,
    };
    let parser = if spec == b'u' {
        ParserKind::DayOfWeek
    } else {
        ParserKind::ListMatcher
    };
    Some(ScnTok::new(
        TokType::Parser,
        flags,
        0,
        0xffff,
        offs,
        parser,
        spec,
    ))
}

/// 格式 tokenizer（ClockGetOrParseScanFormat 的 scan 半部直译）。
fn tokenize_scan_fmt(fmt: &[u8]) -> (Vec<ScnTok>, usize) {
    let mut toks: Vec<ScnTok> = Vec::new();
    let mut space_count = 0usize;
    let e = fmt.len();
    let mut p = 0usize;
    fn word_tok_slot(toks: &mut Vec<ScnTok>, p: usize) -> usize {
        let n = toks.len();
        if n > 0 && toks[n - 1].typ == TokType::Word {
            return n - 1;
        }
        let mut t = ScnTok::new(TokType::Word, 0, 1, 1, FieldOff::None, ParserKind::Month, 0);
        t.word = (p, p);
        toks.push(t);
        toks.len() - 1
    }
    fn scan_word(
        toks: &mut Vec<ScnTok>,
        fmt: &[u8],
        slot_p: usize,
        mut p: usize,
        space_count: &mut usize,
    ) -> usize {
        let _ = word_tok_slot(toks, slot_p);
        while p < fmt.len() && fmt[p] != b'%' {
            if is_space_c(fmt[p]) {
                *space_count += 1;
            }
            p += 1;
        }
        toks.last_mut().unwrap().word.1 = p;
        p
    }
    while p < e {
        if fmt[p] == b'%' {
            if p + 1 >= e {
                p = scan_word(&mut toks, fmt, p, p + 1, &mut space_count);
                continue;
            }
            p += 1;
            match fmt[p] {
                b'%' => {
                    let mut t =
                        ScnTok::new(TokType::Word, 0, 1, 1, FieldOff::None, ParserKind::Month, 0);
                    t.word = (p, p + 1);
                    toks.push(t);
                    p += 1;
                    continue;
                }
                mod_c @ (b'E' | b'O') => {
                    let map_ok = p + 1 < e
                        && match mod_c {
                            b'E' => et_table(fmt[p + 1]).is_some(),
                            _ => ot_table(fmt[p + 1]).is_some(),
                        };
                    if map_ok {
                        let mut t = if mod_c == b'E' {
                            et_table(fmt[p + 1]).unwrap()
                        } else {
                            ot_table(fmt[p + 1]).unwrap()
                        };
                        t.word = (p + 1, p + 2);
                        toks.push(t);
                        accumulate_lookahead(&mut toks);
                        p += 2;
                        continue;
                    }
                    p = scan_word(&mut toks, fmt, p - 1, p, &mut space_count);
                    continue;
                }
                other => match st_table(other) {
                    Some(mut t) => {
                        let is_sp = t.typ == TokType::Char && is_space_c(t.ch);
                        t.word = (p, p + 1);
                        toks.push(t);
                        accumulate_lookahead(&mut toks);
                        if is_sp {
                            space_count += 1;
                        }
                        p += 1;
                        continue;
                    }
                    None => {
                        p = scan_word(&mut toks, fmt, p - 1, p, &mut space_count);
                        continue;
                    }
                },
            }
        } else if is_space_c(fmt[p]) {
            let st = p;
            while p < e && is_space_c(fmt[p]) {
                p += 1;
            }
            let mut t = ScnTok::new(
                TokType::Space,
                0,
                1,
                1,
                FieldOff::None,
                ParserKind::Month,
                0,
            );
            t.word = (st, p);
            toks.push(t);
            space_count += 1;
            continue;
        } else {
            p = scan_word(&mut toks, fmt, p, p + 1, &mut space_count);
            continue;
        }
    }
    let mut end_dist = 0usize;
    for i in (0..toks.len()).rev() {
        toks[i].end_distance = end_dist;
        if toks[i].typ != TokType::Word {
            end_dist += toks[i].min_size;
        } else {
            end_dist += toks[i].word.1 - toks[i].word.0;
        }
    }
    (toks, space_count)
}

/// look-ahead 累积（同型 token 向前传播）。
fn accumulate_lookahead(toks: &mut Vec<ScnTok>) {
    let n = toks.len();
    if n < 2 {
        return;
    }
    let cur = n - 1;
    let cur_typ = toks[cur].typ;
    let mut j = cur - 1;
    while j < n {
        if toks[j].typ != cur_typ {
            break;
        }
        toks[j].look_ah_min += toks[cur].min_size;
        toks[j].look_ah_max += toks[cur].max_size;
        toks[j].look_ah_tok += 1;
        if j == 0 {
            break;
        }
        j -= 1;
    }
}

/// 贪婪搜索长度（DetermineGreedySearchLen 直译）。
#[allow(clippy::too_many_arguments)]
fn greedy_len(
    toks: &[ScnTok],
    fmt: &[u8],
    ti: usize,
    input: &[u8],
    from: usize,
    date_end: usize,
    space_count: i64,
) -> (usize, usize) {
    let tok = &toks[ti];
    let mut min_len = tok.min_size;
    let mut end = date_end;
    let mut p = from + min_len;
    if ti + 1 < toks.len() {
        let dist = tok.end_distance.saturating_add(space_count.max(0) as usize);
        end = end.saturating_sub(dist);
        p = find_token_begin(input, fmt, p.min(end), end, &toks[ti + 1]);
        if p < end {
            min_len = p - from;
        }
    }
    let mut max_len = end.saturating_sub(from);
    if max_len > tok.max_size {
        max_len = tok.max_size;
    }
    if min_len < tok.min_size {
        min_len = tok.min_size;
    }
    if min_len > max_len {
        max_len = min_len;
    }
    if max_len > date_end - from {
        max_len = date_end - from;
    }
    if tok.typ == TokType::Int || tok.typ == TokType::Wide {
        let mut q = from;
        let e = (from + max_len).min(date_end);
        while q < e && input[q].is_ascii_digit() {
            q += 1;
        }
        max_len = q - from;
    }
    if min_len < max_len && tok.look_ah_tok > 0 {
        let la_i = ti + tok.look_ah_tok + 1;
        if la_i < toks.len() {
            let mut pp = from + max_len;
            let mut ee = pp + tok.look_ah_max + space_count as usize + 1;
            if ee > date_end {
                ee = date_end;
            }
            pp += tok.look_ah_min;
            if pp < ee {
                while min_len < max_len {
                    let f = find_token_begin(input, fmt, pp.min(ee), ee, &toks[la_i]);
                    if f < ee {
                        break;
                    }
                    max_len -= 1;
                    pp -= 1;
                    ee -= 1;
                }
            }
        } else {
            let pp = from + max_len + tok.look_ah_min;
            let ee = pp + tok.look_ah_max + space_count as usize + 1;
            if pp > ee {
                max_len -= pp - ee;
                if max_len < min_len {
                    max_len = min_len;
                }
            }
        }
    }
    (min_len, max_len)
}

/// FindTokenBegin（tclClockFmt.c:993-1040 直译）。
fn find_token_begin(input: &[u8], fmt: &[u8], mut p: usize, end: usize, tok: &ScnTok) -> usize {
    if p < end {
        match tok.typ {
            TokType::Int | TokType::Wide => {
                while p < end && !input[p].is_ascii_digit() && !is_space_c(input[p]) {
                    p += utf_next(input, p);
                }
                return p.min(end);
            }
            TokType::Word => {
                let c = fmt.get(tok.word.0).copied().unwrap_or(0);
                return find_char(input, p, end, c);
            }
            TokType::Space => {
                while p < end && !is_space_c(input[p]) {
                    p += utf_next(input, p);
                }
                return p.min(end);
            }
            TokType::Char => return find_char(input, p, end, tok.ch),
            TokType::Parser => {}
        }
    }
    p
}

fn find_char(input: &[u8], mut p: usize, end: usize, c: u8) -> usize {
    while p < end && input[p] != c && !is_space_c(input[p]) {
        p += utf_next(input, p);
    }
    p.min(end)
}

/// UTF-8 下一字节步进。
fn utf_next(input: &[u8], p: usize) -> usize {
    if p + 1 >= input.len() {
        return 1;
    }
    let c = input[p];
    let n = if c < 0x80 {
        1
    } else if c & 0xE0 == 0xC0 {
        2
    } else if c & 0xF0 == 0xE0 {
        3
    } else if c & 0xF8 == 0xF0 {
        4
    } else {
        1
    };
    n.min(input.len() - p)
}

/// ObjListSearch（am/pm/era 词表——贪婪最长、大小写不敏感）。
fn obj_list_search(
    lst: &[&str],
    input: &[u8],
    from: usize,
    min_len: usize,
    max_len: usize,
) -> Option<(usize, usize)> {
    let mut min_len = min_len;
    let mut lf: Option<usize> = None;
    let mut lf_len = 0usize;
    for (i, w) in lst.iter().enumerate() {
        let wb = w.as_bytes();
        let l = wb.len();
        if l >= min_len {
            let lim = (from + max_len).min(input.len());
            let seg = &input[from..lim];
            let seg_l = seg.to_ascii_lowercase();
            let w_l = wb.to_ascii_lowercase();
            let m = if seg_l.len() >= w_l.len() {
                if seg_l.starts_with(&w_l) {
                    w_l.len()
                } else {
                    0
                }
            } else if w_l.starts_with(&seg_l) {
                seg_l.len()
            } else {
                0
            };
            if m > 0 {
                if m < min_len {
                    continue;
                }
                if m < max_len && min_len != max_len {
                    lf = Some(i);
                    lf_len = m;
                    min_len = m + 1;
                    continue;
                }
                return Some((i, m));
            }
        }
    }
    lf.map(|i| (i, lf_len))
}

/// idx-tree 搜索 v2（TclStrIdxTreeSearch 紧凑树语义对位）：
/// * m = 输入与词表的最长公共前缀（大小写不敏感，maxLen 截断）；
/// * 含 m 的紧凑树节点 = 最小边界 b ≥ m——边界 = 路径上的词尾（与
///   输入 lcp == m 的词的 end，≥ m）或路径上的分歧点（两词 lcp ≥ m）；
/// * 节点值 = 恰为 p[:b] 的词的值（无词 = NULL）；
///   NULL + 输入耗尽 = 歧义（C 的 f >= end 面，不回退）；
///   NULL + 输入未耗尽 = prevItem 回退（p 内最长有值词前缀）。
fn tree_search(
    words: &[(String, i64)],
    input: &[u8],
    from: usize,
    min_len: usize,
    max_len: usize,
) -> Option<(i64, usize)> {
    let lim = (from + max_len).min(input.len());
    let seg: Vec<u8> = input[from..lim].to_ascii_lowercase();
    let mut m = 0usize;
    for (w, _) in words {
        let wb = w.as_bytes();
        let c = wb
            .iter()
            .zip(seg.iter())
            .take_while(|(a, b)| a == b)
            .count();
        if c > m {
            m = c;
        }
    }
    if m == 0 {
        return None;
    }
    let p = &seg[..m];
    // 路径端恰为 k 的词的值（k 可大于 p——节点路径延伸过输入）。
    let val_at = |k: usize| -> Option<i64> {
        if k == 0 {
            return None;
        }
        let mut v: Option<i64> = None;
        for (w, val) in words {
            let wb = w.as_bytes();
            if wb.len() == k && wb.starts_with(p) {
                match v {
                    Some(x) if x != *val => return None,
                    _ => v = Some(*val),
                }
            }
        }
        v
    };
    // 边界候选（≥ m）。
    let mut b: Option<usize> = None;
    fn cons(k: usize, m: usize, b: &mut Option<usize>) {
        if k >= m && k < b.unwrap_or(usize::MAX) {
            *b = Some(k);
        }
    }
    for (w, _) in words {
        let wb = w.as_bytes();
        let c = wb.iter().zip(p.iter()).take_while(|(a, b)| a == b).count();
        if c == m {
            // 词与输入共享整段 p：词尾 = 路径上的边界（≥ m 或 == m）。
            cons(wb.len(), m, &mut b);
        }
    }
    for i in 0..words.len() {
        let w1 = words[i].0.as_bytes();
        let c1 = w1.iter().zip(p.iter()).take_while(|(a, b)| a == b).count();
        if c1 < m {
            continue; // w1 不在走查路径上（与输入分歧早于 m）
        }
        for j in (i + 1)..words.len() {
            let w2 = words[j].0.as_bytes();
            let c2 = w2.iter().zip(p.iter()).take_while(|(a, b)| a == b).count();
            if c2 < m {
                continue;
            }
            let k = w1.iter().zip(w2.iter()).take_while(|(a, b)| a == b).count();
            if k >= m {
                // 两词的分歧点在路径上（共享整段 p 后才分歧）。
                cons(k, m, &mut b);
            }
        }
    }
    let b = b?;
    match val_at(b) {
        Some(v) => {
            if m >= min_len {
                Some((v, m))
            } else {
                None
            }
        }
        None => {
            if m >= seg.len() {
                // 输入耗尽于 NULL 节点 = 歧义（f >= end，不回退）。
                None
            } else {
                // prevItem 回退：p 内最长有值词前缀。
                let mut best: Option<(usize, i64)> = None;
                for (w, v) in words {
                    let wb = w.as_bytes();
                    if !wb.is_empty() && wb.len() <= m && p.starts_with(wb) {
                        if best.map(|(bl, _)| wb.len() > bl).unwrap_or(true) {
                            best = Some((wb.len(), *v));
                        }
                    }
                }
                best.and_then(|(l, v)| if l >= min_len { Some((v, l)) } else { None })
            }
        }
    }
}

/// LOCALE_NUMERALS 树词表（缺表 = 默认 "00".."99"）。
fn numerals_words(ldata: Option<&LocaleData>) -> Vec<(String, i64)> {
    let ns = ldata
        .and_then(|l| l.numerals.clone())
        .unwrap_or_else(|| (0..100).map(|i| format!("{:02}", i)).collect());
    ns.into_iter()
        .enumerate()
        .filter(|(_, w)| !w.is_empty())
        .map(|(i, w)| (w.to_lowercase(), i as i64 + 1))
        .collect()
}

fn push_name_words(
    words: &mut Vec<(String, i64)>,
    custom: Option<&Vec<String>>,
    def: &[&str],
    use_def: bool,
) {
    if let Some(v) = custom {
        for (i, w) in v.iter().enumerate() {
            if !w.is_empty() {
                words.push((w.to_lowercase(), i as i64 + 1));
            }
        }
    } else if use_def {
        for (i, w) in def.iter().enumerate() {
            words.push((w.to_lowercase(), i as i64 + 1));
        }
    }
}

fn name_words(ldata: Option<&LocaleData>, months: bool) -> Vec<(String, i64)> {
    let mut words = Vec::new();
    let use_def = ldata.is_none();
    if months {
        push_name_words(
            &mut words,
            ldata.and_then(|l| l.months_full.as_ref()),
            &MONTHS_FULL_DEF,
            use_def,
        );
        push_name_words(
            &mut words,
            ldata.and_then(|l| l.months_abbrev.as_ref()),
            &MONTHS_ABBREV_DEF,
            use_def,
        );
    } else {
        push_name_words(
            &mut words,
            ldata.and_then(|l| l.days_abbrev.as_ref()),
            &DAYS_ABBREV_DEF,
            use_def,
        );
        push_name_words(
            &mut words,
            ldata.and_then(|l| l.days_full.as_ref()),
            &DAYS_FULL_DEF,
            use_def,
        );
    }
    words
}

fn tree_apply(
    words: &[(String, i64)],
    input: &[u8],
    info: &mut DateInfo,
    min: usize,
    max: usize,
) -> Result<i64, ParseRet> {
    let Some((v, l)) = tree_search(words, input, info.date_input, min, max) else {
        return Err(ParseRet::NotMatch);
    };
    info.date_input += l;
    Ok(v)
}

fn set_posix(info: &mut DateInfo, jd: i64, second_of_day: i64) {
    info.date.second_of_day = second_of_day;
    info.date.julian_day = jd;
    info.date.seconds = -JULIAN_SEC_POSIX_EPOCH + SECONDS_PER_DAY * jd + second_of_day;
    info.flags |= CLF_POSIXSEC;
}

fn frac_digits(input: &[u8], start: usize, e: usize) -> Result<(usize, i64, i64), ParseRet> {
    let mut q = start;
    let mut div = 1i64;
    while q < e && input[q].is_ascii_digit() {
        div *= 10;
        q += 1;
    }
    let v = str_to_int(&input[start..q], 1).ok_or(ParseRet::NotMatch)? as i64;
    Ok((q, v, div))
}

fn set_number_field(info: &mut DateInfo, tok: &ScnTok, seg: &[u8], sign: i32) -> bool {
    if tok.typ == TokType::Int {
        match str_to_int(seg, sign) {
            Some(v) => {
                set_int_field(info, tok.offs, v as i64);
                true
            }
            None => false,
        }
    } else {
        match str_to_wide(seg, sign) {
            Some(v) => {
                set_wide_field(info, tok.offs, v);
                true
            }
            None => false,
        }
    }
}

// ── 格式化扫描总入口（TclClockScan + parser procs）───────────

#[allow(clippy::too_many_arguments)]
pub(crate) fn engine_fmt_scan(
    interp: &mut Interp,
    input: &str,
    fmt: &str,
    opts: &ScanOpts,
    tzr0: &TzRes,
    tz_key0: &str,
    gmt_literal0: bool,
    ldata: Option<&LocaleData>,
    cfg: &ClockConfig,
    state: &mut super::clock::TzState,
) -> Result<i64, ScanEngineFail> {
    let (toks, scn_space_count) = tokenize_scan_fmt(fmt.as_bytes());
    let mut info = DateInfo::default();
    init_scan_base(&mut info, opts, tzr0, tz_key0, gmt_literal0, cfg, state);

    let mut tzr = tzr0.clone();
    let mut tz_key = tz_key0.to_string();
    let mut gmt_literal = gmt_literal0;
    let mut opts_flags = opts.flags;
    let mut overflow: Option<ScanEngineFail> = None;

    let input_b = input.as_bytes();
    let fmt_b = fmt.as_bytes();
    let p = 0usize;
    let mut end = input_b.len();
    let mut space_count: i64 = 0;
    {
        let mut q = p;
        let mut x = end;
        while q < end {
            if is_space_c(input_b[q]) {
                q += 1;
                x = q;
                space_count += 1;
                while q < end && is_space_c(input_b[q]) {
                    q += 1;
                    space_count += 1;
                }
                continue;
            }
            x = end;
            q += 1;
        }
        space_count -= (end - x) as i64;
        end = x;
        space_count -= scn_space_count as i64;
        if space_count < 0 {
            space_count = 0;
        }
    }
    info.date_start = p;
    info.date_input = p;
    info.date_end = end;

    let mut ti = 0usize;
    let mut flags: i32 = 0;
    let mut cur_pos = p;
    'scan: while ti < toks.len() {
        let tok = &toks[ti];
        if tok.typ != TokType::Space && tok.typ != TokType::Word && tok.typ != TokType::Char {
            while cur_pos < end && is_space_c(input_b[cur_pos]) {
                space_count -= 1;
                cur_pos += 1;
            }
        }
        info.date_input = cur_pos;
        if cur_pos >= end {
            break;
        }
        match tok.typ {
            TokType::Int | TokType::Wide => {
                let mut sign: i32 = 1;
                if (tok.flags & CLF_SIGNED) != 0 {
                    if input_b[cur_pos] == b'+' {
                        cur_pos += 1;
                        info.date_input = cur_pos;
                    } else if input_b[cur_pos] == b'-' {
                        cur_pos += 1;
                        info.date_input = cur_pos;
                        sign = -1;
                    }
                }
                let (_, size) =
                    greedy_len(&toks, fmt_b, ti, input_b, info.date_input, end, space_count);
                if size < tok.min_size {
                    if (tok.flags & CLF_OPTIONAL) != 0 {
                        ti += 1;
                        continue;
                    }
                    return Err(ScanEngineFail::Mismatch);
                }
                if matches!(tok.offs, FieldOff::None) {
                    cur_pos = info.date_input + size;
                    flags = (flags & !tok.flags) | tok.flags;
                    ti += 1;
                    continue;
                }
                let seg = &input_b[info.date_input..(info.date_input + size).min(input_b.len())];
                if !set_number_field(&mut info, tok, seg, sign) {
                    overflow = Some(ScanEngineFail::TooLarge);
                    break 'scan;
                }
                cur_pos = info.date_input + size;
                flags = (flags & !tok.flags) | tok.flags;
            }
            TokType::Parser => {
                let r = run_parser(
                    interp,
                    &toks,
                    fmt_b,
                    ti,
                    &mut info,
                    input_b,
                    &mut tzr,
                    &mut tz_key,
                    &mut gmt_literal,
                    ldata,
                    end,
                    space_count,
                );
                match r {
                    Ok(()) => {}
                    Err(ParseRet::NotMatch) => {
                        if (tok.flags & CLF_OPTIONAL) != 0 {
                            info.date_input = cur_pos;
                            ti += 1;
                            continue;
                        }
                        return Err(ScanEngineFail::Mismatch);
                    }
                    Err(ParseRet::Error(e)) => return Err(e),
                }
                while cur_pos < info.date_input && cur_pos < input_b.len() {
                    if is_space_c(input_b[cur_pos]) {
                        space_count -= 1;
                    }
                    cur_pos += 1;
                }
                cur_pos = info.date_input;
                flags = (flags & !tok.flags) | tok.flags;
            }
            TokType::Space => {
                if !is_space_c(input_b[cur_pos]) {
                    return Err(ScanEngineFail::Mismatch);
                }
                cur_pos += 1;
                while cur_pos < end && is_space_c(input_b[cur_pos]) {
                    space_count -= 1;
                    cur_pos += 1;
                }
            }
            TokType::Word => {
                let Some(x) = find_word_end(tok, fmt_b, cur_pos, input_b, end) else {
                    return Err(ScanEngineFail::Mismatch);
                };
                cur_pos = x;
            }
            TokType::Char => {
                if input_b[cur_pos] != tok.ch {
                    return Err(ScanEngineFail::Mismatch);
                }
                if is_space_c(tok.ch) {
                    space_count -= 1;
                }
                cur_pos += 1;
            }
        }
        ti += 1;
    }
    if let Some(e) = overflow {
        return Err(e);
    }
    if cur_pos < end && is_space_c(input_b[cur_pos]) {
        while cur_pos < end && is_space_c(input_b[cur_pos]) {
            cur_pos += 1;
        }
    }
    if cur_pos < end {
        return Err(ScanEngineFail::Mismatch);
    }
    while ti < toks.len() {
        let tok = &toks[ti];
        if tok.typ == TokType::Space {
            ti += 1;
            if ti == toks.len() {
                return Err(ScanEngineFail::Mismatch);
            }
        }
        let tok = &toks[ti];
        if (tok.flags & CLF_OPTIONAL) == 0 {
            return Err(ScanEngineFail::Mismatch);
        }
        ti += 1;
    }

    // 优先级合成（POSIXSEC 全块跳过——CLF_EXTENDED 恒关）。
    flags |= info.flags;
    if (flags & CLF_POSIXSEC) == 0 {
        if (flags & CLF_DATE) != 0 && (flags & CLF_JULIANDAY) == 0 {
            info.flags |= CLF_ASSEMBLE_SECONDS | CLF_ASSEMBLE_JULIANDAY;
            let fm = flags & (CLF_MONTH | CLF_DAYOFYEAR | CLF_DAYOFMONTH);
            if fm == (CLF_DAYOFYEAR | CLF_DAYOFMONTH) {
                flags &= !CLF_DAYOFMONTH;
            }
            let clears_week = fm != 0 && fm != CLF_MONTH && fm != (CLF_MONTH | CLF_DAYOFYEAR);
            if clears_week && (flags & CLF_ISO8601YEAR) == 0 {
                flags &= !CLF_ISO8601WEEK;
            } else if fm == 0 && (flags & CLF_DAYOFWEEK) != 0 {
                flags |= CLF_ISO8601WEEK;
            }
            let full_week = ((flags & (CLF_YEAR | CLF_DAYOFYEAR)) == (CLF_YEAR | CLF_DAYOFYEAR))
                || ((flags & (CLF_YEAR | CLF_DAYOFMONTH | CLF_MONTH))
                    == (CLF_YEAR | CLF_DAYOFMONTH | CLF_MONTH));
            if (flags & CLF_ISO8601WEEK) != 0
                && full_week
                && (((flags & CLF_ISO8601CENTURY) == 0 && (flags & CLF_CENTURY) != 0)
                    || (flags & CLF_ISO8601YEAR) == 0)
            {
                flags &= !CLF_ISO8601WEEK;
            }
            if (flags & CLF_YEAR) != 0 {
                if info.date.year < 100 {
                    if (flags & CLF_CENTURY) == 0 {
                        if info.date.year >= cfg.century_switch {
                            info.date.year -= 100;
                        }
                        info.date.year += cfg.year_century;
                    } else {
                        info.date.year += info.century * 100;
                    }
                }
            }
            if (flags & (CLF_ISO8601WEEK | CLF_ISO8601YEAR)) != 0 {
                if (flags & (CLF_ISO8601YEAR | CLF_YEAR)) == CLF_YEAR {
                    info.date.iso8601_year = info.date.year;
                } else if info.date.iso8601_year < 100 {
                    if (flags & CLF_ISO8601CENTURY) == 0 {
                        if info.date.iso8601_year >= cfg.century_switch {
                            info.date.iso8601_year -= 100;
                        }
                        info.date.iso8601_year += cfg.year_century;
                    } else {
                        info.date.iso8601_year += info.century * 100;
                    }
                }
                if (flags & (CLF_ISO8601YEAR | CLF_YEAR)) == CLF_ISO8601YEAR {
                    info.date.year = info.date.iso8601_year;
                }
            }
        }
        if (flags & (CLF_TIME | CLF_LOCALSEC | CLF_POSIXSEC)) == 0 {
            info.flags |= CLF_ASSEMBLE_SECONDS;
            info.date.local_seconds = 0;
        }
        if (flags & CLF_TIME) != 0 {
            info.flags |= CLF_ASSEMBLE_SECONDS;
            info.date.second_of_day = tcl_to_seconds(
                info.date.hour,
                info.date.minutes,
                info.date.second_of_min,
                info.meridian,
            ) as i64;
        } else if (flags & (CLF_LOCALSEC | CLF_POSIXSEC)) == 0 {
            info.flags |= CLF_ASSEMBLE_SECONDS;
            info.date.second_of_day = info.date.local_seconds % SECONDS_PER_DAY;
        }
    }
    info.flags |= flags;
    clock_scan_commit(
        interp,
        &mut info,
        opts,
        &mut opts_flags,
        &tzr,
        &tz_key,
        gmt_literal,
        cfg,
        state,
    )?;
    if (opts.flags & CLF_VALIDATE) != 0 {
        clock_valid_date(
            interp,
            &mut info,
            &mut opts_flags,
            cfg,
            CLF_VALIDATE,
            gmt_literal,
        )
        .map_err(ScanEngineFail::Propagate)?;
    }
    Ok(info.date.seconds)
}

fn set_int_field(info: &mut DateInfo, off: FieldOff, v: i64) {
    match off {
        FieldOff::DayOfMonth => info.date.day_of_month = v,
        FieldOff::Month => info.date.month = v,
        FieldOff::Year => info.date.year = v,
        FieldOff::Hour => info.date.hour = v as i32,
        FieldOff::Minutes => info.date.minutes = v as i32,
        FieldOff::SecondOfMin => info.date.second_of_min = v,
        FieldOff::DayOfYear => info.date.day_of_year = v,
        FieldOff::DateCentury => info.century = v,
        FieldOff::Iso8601Year => info.date.iso8601_year = v,
        FieldOff::Iso8601Week => info.date.iso8601_week = v,
        _ => {}
    }
}

fn set_wide_field(info: &mut DateInfo, off: FieldOff, v: i64) {
    match off {
        FieldOff::JulianDay => info.date.julian_day = v,
        FieldOff::Seconds => info.date.seconds = v,
        FieldOff::LocalSeconds => info.date.local_seconds = v,
        _ => set_int_field(info, off, v),
    }
}

/// FindWordEnd（格式 word 与输入的不区分大小写匹配）。
fn find_word_end(tok: &ScnTok, fmt: &[u8], p: usize, input: &[u8], end: usize) -> Option<usize> {
    let (ws, we) = tok.word;
    let w = &fmt[ws..we];
    if w.len() == 1 {
        if input[p] == w[0] || input[p].to_ascii_lowercase() == w[0].to_ascii_lowercase() {
            return Some(p + 1);
        }
        return None;
    }
    let seg = &input[p..end.min(input.len())];
    let seg_l = seg.to_ascii_lowercase();
    let w_l = w.to_ascii_lowercase();
    if seg_l.len() >= w_l.len() && seg_l.starts_with(&w_l) {
        Some(p + w_l.len())
    } else {
        None
    }
}

enum ParseRet {
    NotMatch,
    Error(ScanEngineFail),
}

pub(crate) const MONTHS_FULL_DEF: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
pub(crate) const MONTHS_ABBREV_DEF: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
pub(crate) const DAYS_ABBREV_DEF: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
pub(crate) const DAYS_FULL_DEF: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

fn scan_digits(input: &[u8], mut q: usize, e: usize) -> usize {
    while q < e && input[q].is_ascii_digit() {
        q += 1;
    }
    q
}

/// 解析 proc 分发（ClockScnToken_*_Proc 对位）。
#[allow(clippy::too_many_arguments)]
fn run_parser(
    interp: &mut Interp,
    toks: &[ScnTok],
    fmt: &[u8],
    ti: usize,
    info: &mut DateInfo,
    input: &[u8],
    tzr: &mut TzRes,
    tz_key: &mut String,
    gmt_literal: &mut bool,
    ldata: Option<&LocaleData>,
    end: usize,
    space_count: i64,
) -> Result<(), ParseRet> {
    let tok = &toks[ti];
    let (min_len, max_len) = greedy_len(toks, fmt, ti, input, info.date_input, end, space_count);
    match tok.parser {
        ParserKind::Month => {
            info.date.month = tree_apply(&name_words(ldata, true), input, info, min_len, max_len)?;
            Ok(())
        }
        ParserKind::DayOfWeek => {
            let cur_tok = fmt.get(tok.word.0).copied().unwrap_or(0);
            let is_a = cur_tok == b'a' || cur_tok == b'A';
            if !is_a && ((min_len <= 1 && max_len >= 1) || tok.ch == b'u' || tok.ch == b'w') {
                let mut val: i64 = -1;
                if tok.ch != b'u' && tok.ch != b'w' {
                    if input[info.date_input].is_ascii_digit() {
                        val = (input[info.date_input] - b'0') as i64;
                    }
                } else {
                    val = tree_apply(&numerals_words(ldata), input, info, min_len, max_len)? - 1;
                }
                if val == -1 {
                    return Err(ParseRet::NotMatch);
                }
                let val = if val == 0 { 7 } else { val };
                if val > 7 {
                    set_ec_elems(interp, &["CLOCK", "badDayOfWeek"]);
                    return Err(ParseRet::Error(ScanEngineFail::Propagate(Error::Msg(
                        "day of week is greater than 7".to_string(),
                    ))));
                }
                info.date.day_of_week = val;
                info.date_input += 1;
                return Ok(());
            }
            let v = tree_apply(&name_words(ldata, false), input, info, min_len, max_len)?;
            info.date.day_of_week = if v == 1 { 7 } else { v - 1 };
            Ok(())
        }
        ParserKind::AmPm => {
            let am = ldata.and_then(|l| l.am.as_deref()).unwrap_or("am");
            let pm = ldata.and_then(|l| l.pm.as_deref()).unwrap_or("pm");
            let Some((val, l)) =
                obj_list_search(&[am, pm], input, info.date_input, min_len, max_len)
            else {
                return Err(ParseRet::NotMatch);
            };
            info.meridian = if val == 0 { Meridian::Am } else { Meridian::Pm };
            info.date_input += l;
            Ok(())
        }
        ParserKind::LocaleERA => {
            let bce = ldata.and_then(|l| l.bce.as_deref()).unwrap_or("B.C.E.");
            let ce = ldata.and_then(|l| l.ce.as_deref()).unwrap_or("C.E.");
            let Some((val, l)) = obj_list_search(
                &[bce, ce, "b.c.e.", "c.e.", "b.c.", "a.d."],
                input,
                info.date_input,
                min_len,
                max_len,
            ) else {
                return Err(ParseRet::NotMatch);
            };
            let is_ce = val & 1 == 1;
            info.date.bce = !is_ce;
            info.date_flags = if is_ce {
                info.date_flags & !CLF_BCE
            } else {
                info.date_flags | CLF_BCE
            };
            info.date_input += l;
            Ok(())
        }
        ParserKind::ListMatcher => {
            let v = tree_apply(&numerals_words(ldata), input, info, min_len, max_len)?;
            if !matches!(tok.offs, FieldOff::None) {
                set_int_field(info, tok.offs, v - 1);
            }
            Ok(())
        }
        ParserKind::Jdn => {
            let astro = tok.ch == b'j';
            let mut q = info.date_input;
            let e = (q + max_len).min(end);
            if q >= e {
                return Err(ParseRet::NotMatch);
            }
            let mut sign = 1i64;
            if input[q] == b'+' || input[q] == b'-' {
                sign = if input[q] == b'-' { -1 } else { 1 };
                q += 1;
            }
            let s = q;
            q = scan_digits(input, q, e);
            let int_jd = str_to_wide(&input[s..q], sign as i32).ok_or(ParseRet::NotMatch)?;
            info.date_input = q;
            if q >= e || input[q] != b'.' {
                if astro {
                    set_posix(info, int_jd, 43200);
                } else {
                    info.date.julian_day = int_jd;
                }
                return Ok(());
            }
            let (q, fract, div) = frac_digits(input, q + 1, e)?;
            info.date_input = q;
            let mut fract_jd = (if astro { 43200i64 } else { 0 }) + SECONDS_PER_DAY * fract / div;
            let mut jd = int_jd;
            if fract_jd >= SECONDS_PER_DAY {
                fract_jd %= SECONDS_PER_DAY;
                jd += 1;
            }
            set_posix(info, jd, fract_jd);
            Ok(())
        }
        ParserKind::TimeZone => {
            let mut q = info.date_input;
            let mut len = 0usize;
            let tz: String;
            if q >= end {
                return Err(ParseRet::NotMatch);
            }
            if input[q] == b'+' || input[q] == b'-' {
                let mut buf = String::new();
                buf.push(input[q] as char);
                q += 1;
                len += 1;
                let mlen = max_len.min(9);
                while len + 1 < mlen {
                    if q >= end || !input[q].is_ascii_digit() {
                        break;
                    }
                    buf.push(input[q] as char);
                    q += 1;
                    len += 1;
                    if q >= end || !input[q].is_ascii_digit() {
                        break;
                    }
                    buf.push(input[q] as char);
                    q += 1;
                    len += 1;
                    if len + 2 < mlen && q < end && input[q] == b':' {
                        q += 1;
                        len += 1;
                    }
                }
                if len < min_len {
                    return Err(ParseRet::NotMatch);
                }
                tz = buf;
            } else {
                let mlen = max_len.min(4);
                while len < mlen {
                    if q >= end {
                        break;
                    }
                    let c = input[q];
                    if (c & 0x80) != 0 || (!c.is_ascii_alphabetic() && !c.is_ascii_digit()) {
                        break;
                    }
                    q += 1;
                    len += 1;
                }
                if len < min_len {
                    return Err(ParseRet::NotMatch);
                }
                tz = String::from_utf8_lossy(&input[info.date_input..q]).into_owned();
            }
            // 时区名原样（数值形无冒号）。
            let (t, k) = setup_zone(interp, &tz)
                .map_err(|e| ParseRet::Error(ScanEngineFail::Propagate(e)))?;
            *tzr = t;
            *tz_key = k;
            *gmt_literal = tz.eq_ignore_ascii_case(":gmt");
            info.date_input = q;
            Ok(())
        }
        ParserKind::StarDate => {
            let mut q = info.date_input;
            let e = (q + max_len).min(end);
            if e - q < 9 || input[q..q + 9].to_ascii_lowercase() != b"stardate " {
                return Err(ParseRet::NotMatch);
            }
            q += 9;
            while q < e && is_space_c(input[q]) {
                q += 1;
            }
            if q >= e {
                return Err(ParseRet::NotMatch);
            }
            if input[q] == b'+' {
                q += 1;
            }
            let s = q;
            q = scan_digits(input, q, e);
            if q >= e || q - s < 4 {
                return Err(ParseRet::NotMatch);
            }
            let year = str_to_int(&input[s..q - 3], 1).ok_or(ParseRet::NotMatch)? as i64;
            let fract_year = str_to_int(&input[q - 3..q], 1).ok_or(ParseRet::NotMatch)? as i64;
            if q >= e || input[q] != b'.' {
                return Err(ParseRet::NotMatch);
            }
            let (q, fract_day, fract_day_div) = frac_digits(input, q + 1, e)?;
            info.date_input = q;
            let mut f = ClockDateFields {
                year: year + 1946,
                bce: false,
                bgreg: false,
                ..Default::default()
            };
            let leap = if year_is_leap(f.year) { 366i64 } else { 365i64 };
            let prod = fract_year * leap;
            f.day_of_year = prod / 1000 + 1 + (prod % 1000 >= 500) as i64;
            tcl_jd_from_era_year_day(&mut f, GREGORIAN_CHANGE_JDN);
            info.date.year = f.year;
            info.date.bce = false;
            info.date.bgreg = f.bgreg;
            info.date.day_of_year = f.day_of_year;
            info.date.julian_day = f.julian_day;
            info.date.local_seconds = -JULIAN_SEC_POSIX_EPOCH
                + SECONDS_PER_DAY * f.julian_day
                + SECONDS_PER_DAY * fract_day / fract_day_div;
            info.flags |= CLF_LOCALSEC;
            Ok(())
        }
    }
}
