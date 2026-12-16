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

#![allow(dead_code, non_upper_case_globals)]

use super::clock::{
    clock_gregorian_era_year_day, clock_is_greg_leap, clock_jd_from_monthday,
    clock_jd_from_weekday, clock_lookup_last_transition, clock_month_day,
    clock_weekday_on_or_before, clock_year_week_day, LocaleData, TzRes,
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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Meridian {
    Am = 0,
    Pm = 1,
    Mer24 = 2,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum DstMode {
    On = 0,
    Off = 1,
    Maybe = 2,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RelPtr {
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
    pub space_count: i64,
    pub digit_count: i64,
    pub century: i64,
    /// yydate 的 flags 位（CLF_BCE——与 rtcl 布尔双写）。
    pub date_flags: i32,
    pub messages: String,
    pub separatrix: &'static str,
}

impl DateInfo {
    pub(crate) fn new() -> Self {
        DateInfo {
            date_start: 0,
            date_input: 0,
            date_end: 0,
            date: ClockDateFields::default(),
            flags: 0,
            err_flags: 0,
            meridian: Meridian::Mer24,
            timezone: 0,
            dst_mode: DstMode::Maybe,
            rel_month: 0,
            rel_day: 0,
            rel_seconds: 0,
            rel_pointer: RelPtr::Seconds,
            month_ordinal_incr: 0,
            month_ordinal: 0,
            day_ordinal: 0,
            space_count: 0,
            digit_count: 0,
            century: 0,
            date_flags: 0,
            messages: String::new(),
            separatrix: "",
        }
    }

    /// yyIncrFlags（tclGetDate.y:82-87）——重复 item 检出即 YYABORT。
    fn incr_flags(&mut self, f: i32) -> Result<(), ()> {
        self.err_flags |= self.flags & f;
        if self.err_flags != 0 {
            return Err(());
        }
        self.flags |= f;
        Ok(())
    }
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

const MONTH_DAY_TABLE: &[TableEnt] = &[
    TableEnt {
        name: "january",
        typ: 8,
        val: 1,
    }, // tMONTH
    TableEnt {
        name: "february",
        typ: 8,
        val: 2,
    },
    TableEnt {
        name: "march",
        typ: 8,
        val: 3,
    },
    TableEnt {
        name: "april",
        typ: 8,
        val: 4,
    },
    TableEnt {
        name: "may",
        typ: 8,
        val: 5,
    },
    TableEnt {
        name: "june",
        typ: 8,
        val: 6,
    },
    TableEnt {
        name: "july",
        typ: 8,
        val: 7,
    },
    TableEnt {
        name: "august",
        typ: 8,
        val: 8,
    },
    TableEnt {
        name: "september",
        typ: 8,
        val: 9,
    },
    TableEnt {
        name: "sept",
        typ: 8,
        val: 9,
    },
    TableEnt {
        name: "october",
        typ: 8,
        val: 10,
    },
    TableEnt {
        name: "november",
        typ: 8,
        val: 11,
    },
    TableEnt {
        name: "december",
        typ: 8,
        val: 12,
    },
    TableEnt {
        name: "sunday",
        typ: 4,
        val: 7,
    }, // tDAY
    TableEnt {
        name: "monday",
        typ: 4,
        val: 1,
    },
    TableEnt {
        name: "tuesday",
        typ: 4,
        val: 2,
    },
    TableEnt {
        name: "tues",
        typ: 4,
        val: 2,
    },
    TableEnt {
        name: "wednesday",
        typ: 4,
        val: 3,
    },
    TableEnt {
        name: "wednes",
        typ: 4,
        val: 3,
    },
    TableEnt {
        name: "thursday",
        typ: 4,
        val: 4,
    },
    TableEnt {
        name: "thur",
        typ: 4,
        val: 4,
    },
    TableEnt {
        name: "thurs",
        typ: 4,
        val: 4,
    },
    TableEnt {
        name: "friday",
        typ: 4,
        val: 5,
    },
    TableEnt {
        name: "saturday",
        typ: 4,
        val: 6,
    },
];

const UNITS_TABLE: &[TableEnt] = &[
    TableEnt {
        name: "year",
        typ: 9,
        val: 12,
    }, // tRMONTH_UNIT
    TableEnt {
        name: "month",
        typ: 9,
        val: 1,
    },
    TableEnt {
        name: "fortnight",
        typ: 23,
        val: 14,
    }, // tRDAY_UNIT
    TableEnt {
        name: "week",
        typ: 23,
        val: 7,
    },
    TableEnt {
        name: "day",
        typ: 23,
        val: 1,
    },
    TableEnt {
        name: "hour",
        typ: 12,
        val: 3600,
    }, // tRSEC_UNIT
    TableEnt {
        name: "minute",
        typ: 12,
        val: 60,
    },
    TableEnt {
        name: "min",
        typ: 12,
        val: 60,
    },
    TableEnt {
        name: "second",
        typ: 12,
        val: 1,
    },
    TableEnt {
        name: "sec",
        typ: 12,
        val: 1,
    },
];

const OTHER_TABLE: &[TableEnt] = &[
    TableEnt {
        name: "tomorrow",
        typ: 22,
        val: 1,
    }, // tDAY_UNIT
    TableEnt {
        name: "yesterday",
        typ: 22,
        val: -1,
    },
    TableEnt {
        name: "today",
        typ: 22,
        val: 0,
    },
    TableEnt {
        name: "now",
        typ: 11,
        val: 0,
    }, // tSEC_UNIT
    TableEnt {
        name: "last",
        typ: 13,
        val: -1,
    }, // tUNUMBER
    TableEnt {
        name: "this",
        typ: 11,
        val: 0,
    },
    TableEnt {
        name: "next",
        typ: 24,
        val: 1,
    }, // tNEXT
    TableEnt {
        name: "ago",
        typ: 3,
        val: 1,
    }, // tAGO
    TableEnt {
        name: "epoch",
        typ: 17,
        val: 0,
    }, // tEPOCH
    TableEnt {
        name: "stardate",
        typ: 10,
        val: 0,
    }, // tSTARDATE
];

/// TimezoneTable（tclGetDate.y:589-670——值 = 分钟（HOUR(x) = 60*x，
/// C int 除法 7/2 = 3 等）；正 = 西偏——minEast = -yyTimezone 链；
/// 含 #if 0 段剔除）。
const TIMEZONE_TABLE: &[TableEnt] = &[
    TableEnt {
        name: "gmt",
        typ: 14,
        val: 0,
    },
    TableEnt {
        name: "ut",
        typ: 14,
        val: 0,
    },
    TableEnt {
        name: "utc",
        typ: 14,
        val: 0,
    },
    TableEnt {
        name: "uct",
        typ: 14,
        val: 0,
    },
    TableEnt {
        name: "wet",
        typ: 14,
        val: 0,
    },
    TableEnt {
        name: "bst",
        typ: 5,
        val: 0,
    },
    TableEnt {
        name: "wat",
        typ: 14,
        val: 60,
    },
    TableEnt {
        name: "at",
        typ: 14,
        val: 120,
    },
    TableEnt {
        name: "nft",
        typ: 14,
        val: 60 * (7 / 2),
    },
    TableEnt {
        name: "nst",
        typ: 14,
        val: 60 * (7 / 2),
    },
    TableEnt {
        name: "ndt",
        typ: 5,
        val: 60 * (7 / 2),
    },
    TableEnt {
        name: "ast",
        typ: 14,
        val: 240,
    },
    TableEnt {
        name: "adt",
        typ: 5,
        val: 240,
    },
    TableEnt {
        name: "est",
        typ: 14,
        val: 300,
    },
    TableEnt {
        name: "edt",
        typ: 5,
        val: 300,
    },
    TableEnt {
        name: "cst",
        typ: 14,
        val: 360,
    },
    TableEnt {
        name: "cdt",
        typ: 5,
        val: 360,
    },
    TableEnt {
        name: "mst",
        typ: 14,
        val: 420,
    },
    TableEnt {
        name: "mdt",
        typ: 5,
        val: 420,
    },
    TableEnt {
        name: "pst",
        typ: 14,
        val: 480,
    },
    TableEnt {
        name: "pdt",
        typ: 5,
        val: 480,
    },
    TableEnt {
        name: "yst",
        typ: 14,
        val: 540,
    },
    TableEnt {
        name: "ydt",
        typ: 5,
        val: 540,
    },
    TableEnt {
        name: "akst",
        typ: 14,
        val: 540,
    },
    TableEnt {
        name: "akdt",
        typ: 5,
        val: 540,
    },
    TableEnt {
        name: "hst",
        typ: 14,
        val: 600,
    },
    TableEnt {
        name: "hdt",
        typ: 5,
        val: 600,
    },
    TableEnt {
        name: "cat",
        typ: 14,
        val: 600,
    },
    TableEnt {
        name: "ahst",
        typ: 14,
        val: 600,
    },
    TableEnt {
        name: "nt",
        typ: 14,
        val: 660,
    },
    TableEnt {
        name: "idlw",
        typ: 14,
        val: 720,
    },
    TableEnt {
        name: "cet",
        typ: 14,
        val: -60,
    },
    TableEnt {
        name: "cest",
        typ: 5,
        val: -60,
    },
    TableEnt {
        name: "met",
        typ: 14,
        val: -60,
    },
    TableEnt {
        name: "mewt",
        typ: 14,
        val: -60,
    },
    TableEnt {
        name: "mest",
        typ: 5,
        val: -60,
    },
    TableEnt {
        name: "swt",
        typ: 14,
        val: -60,
    },
    TableEnt {
        name: "sst",
        typ: 5,
        val: -60,
    },
    TableEnt {
        name: "fwt",
        typ: 14,
        val: -60,
    },
    TableEnt {
        name: "fst",
        typ: 5,
        val: -60,
    },
    TableEnt {
        name: "eet",
        typ: 14,
        val: -120,
    },
    TableEnt {
        name: "bt",
        typ: 14,
        val: -180,
    },
    TableEnt {
        name: "it",
        typ: 14,
        val: -(60 * (11 / 2)),
    },
    TableEnt {
        name: "zp4",
        typ: 14,
        val: -240,
    },
    TableEnt {
        name: "zp5",
        typ: 14,
        val: -300,
    },
    TableEnt {
        name: "ist",
        typ: 14,
        val: -(60 * (11 / 2)),
    },
    TableEnt {
        name: "zp6",
        typ: 14,
        val: -360,
    },
    TableEnt {
        name: "wast",
        typ: 14,
        val: -420,
    },
    TableEnt {
        name: "wadt",
        typ: 5,
        val: -420,
    },
    TableEnt {
        name: "jt",
        typ: 14,
        val: -(60 * (15 / 2)),
    },
    TableEnt {
        name: "cct",
        typ: 14,
        val: -480,
    },
    TableEnt {
        name: "jst",
        typ: 14,
        val: -540,
    },
    TableEnt {
        name: "jdt",
        typ: 5,
        val: -540,
    },
    TableEnt {
        name: "kst",
        typ: 14,
        val: -540,
    },
    TableEnt {
        name: "kdt",
        typ: 5,
        val: -540,
    },
    TableEnt {
        name: "cast",
        typ: 14,
        val: -(60 * (19 / 2)),
    },
    TableEnt {
        name: "cadt",
        typ: 5,
        val: -(60 * (19 / 2)),
    },
    TableEnt {
        name: "east",
        typ: 14,
        val: -600,
    },
    TableEnt {
        name: "eadt",
        typ: 5,
        val: -600,
    },
    TableEnt {
        name: "gst",
        typ: 14,
        val: -600,
    },
    TableEnt {
        name: "nzt",
        typ: 14,
        val: -720,
    },
    TableEnt {
        name: "nzst",
        typ: 14,
        val: -720,
    },
    TableEnt {
        name: "nzdt",
        typ: 5,
        val: -720,
    },
    TableEnt {
        name: "idle",
        typ: 14,
        val: -720,
    },
    TableEnt {
        name: "dst",
        typ: 18,
        val: 0,
    }, // tDST
];

/// MilitaryTable（tclGetDate.y:676-703——值 = 分钟）。
const MILITARY_TABLE: &[TableEnt] = &[
    TableEnt {
        name: "a",
        typ: 14,
        val: -60,
    },
    TableEnt {
        name: "b",
        typ: 14,
        val: -120,
    },
    TableEnt {
        name: "c",
        typ: 14,
        val: -180,
    },
    TableEnt {
        name: "d",
        typ: 14,
        val: -240,
    },
    TableEnt {
        name: "e",
        typ: 14,
        val: -300,
    },
    TableEnt {
        name: "f",
        typ: 14,
        val: -360,
    },
    TableEnt {
        name: "g",
        typ: 14,
        val: -420,
    },
    TableEnt {
        name: "h",
        typ: 14,
        val: -480,
    },
    TableEnt {
        name: "i",
        typ: 14,
        val: -540,
    },
    TableEnt {
        name: "k",
        typ: 14,
        val: -600,
    },
    TableEnt {
        name: "l",
        typ: 14,
        val: -660,
    },
    TableEnt {
        name: "m",
        typ: 14,
        val: -720,
    },
    TableEnt {
        name: "n",
        typ: 14,
        val: 60,
    },
    TableEnt {
        name: "o",
        typ: 14,
        val: 120,
    },
    TableEnt {
        name: "p",
        typ: 14,
        val: 180,
    },
    TableEnt {
        name: "q",
        typ: 14,
        val: 240,
    },
    TableEnt {
        name: "r",
        typ: 14,
        val: 300,
    },
    TableEnt {
        name: "s",
        typ: 14,
        val: 360,
    },
    TableEnt {
        name: "t",
        typ: 14,
        val: 420,
    },
    TableEnt {
        name: "u",
        typ: 14,
        val: 480,
    },
    TableEnt {
        name: "v",
        typ: 14,
        val: 540,
    },
    TableEnt {
        name: "w",
        typ: 14,
        val: 600,
    },
    TableEnt {
        name: "x",
        typ: 14,
        val: 660,
    },
    TableEnt {
        name: "y",
        typ: 14,
        val: 720,
    },
    TableEnt {
        name: "z",
        typ: 14,
        val: 0,
    },
];

// ── token 编号（yytname 0..32；字符 token 26..32）────────────

const T_EOF: i32 = 0;
const T_INVALID: i32 = 2;
const T_AG0: i32 = 3;
const T_DAY: i32 = 4;
const T_DAYZONE: i32 = 5;
const T_ID: i32 = 6;
const T_MERIDIAN: i32 = 7;
const T_MONTH: i32 = 8;
const T_RMONTH_UNIT: i32 = 9;
const T_STARDATE: i32 = 10;
const T_SEC_UNIT: i32 = 11;
const T_RSEC_UNIT: i32 = 12;
const T_UNUMBER: i32 = 13;
const T_ZONE: i32 = 14;
const T_ZONEWO4: i32 = 15;
const T_ZONEWO2: i32 = 16;
const T_EPOCH: i32 = 17;
const T_DST: i32 = 18;
const T_ISOBAS8: i32 = 19;
const T_ISOBAS6: i32 = 20;
const T_ISOBASL: i32 = 21;
const T_DAY_UNIT: i32 = 22;
const T_RDAY_UNIT: i32 = 23;
const T_NEXT: i32 = 24;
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

/// Clock_str2wideInt 直译（19 位域 + 正负边界——%s/-base 的
/// i64::MIN 面走负号路径）。
fn str_to_wide(p: &[u8], sign: i32) -> Option<i64> {
    if p.len() > 19 {
        return None;
    }
    let mut val: i64 = 0;
    if p.len() <= 18 || p[0] <= b'8' {
        for &c in p {
            val = val * 10 + (c - b'0') as i64;
        }
        return Some(if sign >= 0 { val } else { -val });
    }
    let last = (p[p.len() - 1] - b'0') as i64;
    let body = &p[..p.len() - 1];
    for &c in body {
        val = val * 10 + (c - b'0') as i64;
    }
    const WIDE_MAX: i64 = i64::MAX;
    const WIDE_MIN: i64 = i64::MIN;
    if sign >= 0 {
        if val > WIDE_MAX / 10 || (val == WIDE_MAX / 10 && last > WIDE_MAX % 10) {
            return None;
        }
        Some(val * 10 + last)
    } else {
        let nval = -val;
        if nval < WIDE_MIN / 10 || (nval == WIDE_MIN / 10 && last > -(WIDE_MIN % 10)) {
            return None;
        }
        Some(nval * 10 - last)
    }
}

/// Clock_str2int（int 域 + 边界）。
fn str_to_int(p: &[u8], sign: i32) -> Option<i32> {
    if p.len() > 10 {
        return None;
    }
    let mut val: i32 = 0;
    if p.len() <= 9 || p[0] <= b'1' {
        for &c in p {
            val = val.wrapping_mul(10).wrapping_add((c - b'0') as i32);
        }
        return Some(if sign >= 0 { val } else { -val });
    }
    let last = (p[p.len() - 1] - b'0') as i32;
    let body = &p[..p.len() - 1];
    for &c in body {
        val = val.wrapping_mul(10).wrapping_add((c - b'0') as i32);
    }
    const INT_MAX: i32 = i32::MAX;
    const INT_MIN: i32 = i32::MIN;
    if sign >= 0 {
        if val > INT_MAX / 10 || (val == INT_MAX / 10 && last > INT_MAX % 10) {
            return None;
        }
        Some(val * 10 + last)
    } else {
        let nval = -val;
        let rem = INT_MIN % 10;
        if nval < INT_MIN / 10
            || (nval == INT_MIN / 10 && (rem < 0 && last > -rem || rem >= 0 && last > 10 - rem))
        {
            return None;
        }
        Some(nval * 10 - last)
    }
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

fn lookup_word(word: &str) -> (i32, i64) {
    let lower = word.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    // am/pm（先于缩写处理——LookupWord :779-786）。
    if bytes == b"am" || bytes == b"a.m." {
        return (T_MERIDIAN, Meridian::Am as i64);
    }
    if bytes == b"pm" || bytes == b"p.m." {
        return (T_MERIDIAN, Meridian::Pm as i64);
    }
    let mut buff = lower.clone();
    let mut abbrev = false;
    if buff.len() == 3 {
        abbrev = true;
    } else if buff.len() == 4 && buff.as_bytes()[3] == b'.' {
        abbrev = true;
        buff.truncate(3);
    }
    let mut bp = buff.as_bytes().to_vec();
    if abbrev {
        for tp in MONTH_DAY_TABLE {
            let nb = tp.name.as_bytes();
            if nb.len() >= 3 && &bp[0..3] == &nb[0..3] {
                return (tp.typ, tp.val);
            }
        }
    } else {
        for tp in MONTH_DAY_TABLE {
            if bp == tp.name.as_bytes() {
                return (tp.typ, tp.val);
            }
        }
    }
    for tp in TIMEZONE_TABLE {
        if bp == tp.name.as_bytes() {
            return (tp.typ, tp.val);
        }
    }
    for tp in UNITS_TABLE {
        if bp == tp.name.as_bytes() {
            return (tp.typ, tp.val);
        }
    }
    // 剥复数 s 再试单位表（剥形**沿用**——"this" → "thi" 落 OtherTable
    // 不中 → tID，oracle 同形）。
    if bp.len() > 1 && bp[bp.len() - 1] == b's' {
        bp.truncate(bp.len() - 1);
        for tp in UNITS_TABLE {
            if bp == tp.name.as_bytes() {
                return (tp.typ, tp.val);
            }
        }
    }
    for tp in OTHER_TABLE {
        if bp == tp.name.as_bytes() {
            return (tp.typ, tp.val);
        }
    }
    // 军事时区（单字母字母表——剥形后长度 1 亦可）。
    if bp.len() == 1 && bp[0] < 0x80 && is_alpha(bp[0]) {
        for tp in MILITARY_TABLE {
            if bp == tp.name.as_bytes() {
                return (tp.typ, tp.val);
            }
        }
    }
    // 剥句点再试时区表。
    let stripped: Vec<u8> = bp.iter().copied().filter(|&c| c != b'.').collect();
    if stripped.len() != bp.len() {
        for tp in TIMEZONE_TABLE {
            if stripped == tp.name.as_bytes() {
                return (tp.typ, tp.val);
            }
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
                match str_to_wide(&input[cur..cur + 8], 1) {
                    Some(v) => {
                        info.digit_count = 8;
                        cur += 8;
                        out_num = v;
                        out_tok = T_ISOBASL;
                        last_col_set = Some((cur - start_pos - 1) as i64);
                        break 'outer;
                    }
                    None => {
                        out_tok = T_ID;
                        break 'outer;
                    }
                }
            }
            match str_to_wide(&input[cur..p], 1) {
                Some(v) => {
                    cur = p;
                    out_num = v;
                    if dc == 8 {
                        out_tok = T_ISOBAS8;
                        last_col_set = Some((cur - start_pos - 1) as i64);
                        break 'outer;
                    }
                    if dc == 6 {
                        out_tok = T_ISOBAS6;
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
                None => {
                    out_tok = T_ID;
                    break 'outer;
                }
            }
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
                    let d2 = is_digit(at(cur + 2));
                    let d3 = is_digit(at(cur + 3));
                    if !d2 || !d3 {
                        out_tok = T_ZONEWO2;
                        break 'outer;
                    }
                    let d4 = is_digit(at(cur + 4));
                    let d5 = is_digit(at(cur + 5));
                    if d4 && !d5 {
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
static YYPACT: [i16; 107] = [
    -35, 53, -35, -24, -35, 2, 36, -35, -3, 6, -14, -14, -35, -2, 10, 28, -35, 31, -35, -35, -35,
    25, -35, -35, -35, -35, -35, -35, -35, -13, -35, -35, -35, 49, 17, -35, 22, -35, 35, -35, -24,
    -35, -35, -35, 57, -35, -35, 67, 77, 71, 78, -35, 36, 36, -35, -35, -35, -35, -35, -35, 54,
    -35, -35, 22, -35, -35, -35, -35, 58, -35, 4, 63, 22, -35, -35, 79, 80, -35, 68, 61, 69, 66,
    -35, -35, -35, -35, 70, -35, -35, -35, -35, -35, 94, 22, -35, -35, -35, 86, 87, 88, 89, -35,
    -35, -35, -35, -35, -35,
];
static YYDEFACT: [i16; 107] = [
    2, 0, 1, 27, 20, 0, 0, 69, 74, 19, 0, 0, 41, 47, 48, 0, 70, 0, 64, 65, 3, 75, 4, 5, 10, 8, 49,
    6, 7, 36, 11, 12, 9, 57, 0, 63, 0, 13, 25, 28, 38, 71, 73, 72, 0, 29, 16, 40, 0, 0, 0, 18, 0,
    0, 54, 53, 32, 43, 68, 66, 71, 67, 61, 0, 76, 17, 46, 45, 0, 56, 23, 0, 0, 60, 26, 0, 0, 42,
    15, 0, 0, 34, 21, 22, 44, 62, 0, 50, 51, 52, 31, 24, 71, 0, 59, 39, 55, 0, 0, 0, 0, 30, 58, 14,
    37, 33, 35,
];
static yypgoto: [i16; 26] = [
    -35, -35, -35, 37, -35, -35, -35, -35, 64, -35, -35, -35, -35, -35, -35, -35, -35, -35, -35,
    -35, 76, -34, -35, -6, -35, -35,
];
static yydefgoto: [i16; 26] = [
    0, 1, 20, 21, 22, 23, 24, 91, 39, 25, 26, 27, 28, 68, 29, 89, 30, 31, 32, 33, 34, 62, 35, 36,
    37, 65,
];
static yytable: [i16; 106] = [
    44, 45, 73, 38, 46, 47, -71, -73, 90, -71, -73, 63, 66, -71, 18, 40, -71, 67, 19, -72, -71,
    -73, -72, 48, 51, 49, 50, -71, 72, 85, 70, 58, 64, -72, 59, 56, 42, 43, 94, 57, 58, 54, 71, 59,
    60, 61, 82, 83, 55, 41, 42, 43, 69, 2, 61, 42, 43, 3, 4, 102, 74, 5, 84, 6, 7, 93, 8, 9, 10,
    11, 12, 86, 13, 14, 15, 16, 92, 17, 87, 79, 77, 18, 42, 43, 80, 19, 52, 53, 76, 98, 78, 81, 95,
    96, 97, 100, 48, 99, 101, 103, 104, 105, 106, 0, 75, 88,
];
static yycheck: [i16; 106] = [
    6, 4, 36, 27, 7, 8, 9, 9, 4, 12, 12, 17, 25, 9, 28, 13, 12, 30, 32, 9, 23, 23, 12, 26, 18, 28,
    29, 23, 34, 63, 13, 9, 7, 23, 12, 4, 19, 20, 72, 8, 9, 13, 25, 12, 13, 23, 52, 53, 20, 13, 19,
    20, 3, 0, 23, 19, 20, 4, 5, 93, 25, 8, 8, 10, 11, 71, 13, 14, 15, 16, 17, 13, 19, 20, 21, 22,
    13, 24, 20, 8, 13, 28, 19, 20, 13, 32, 10, 11, 31, 28, 13, 13, 13, 13, 26, 29, 26, 28, 4, 13,
    13, 13, 13, -1, 40, 68,
];
static YYSTOS: [i16; 107] = [
    0, 34, 0, 4, 5, 8, 10, 11, 13, 14, 15, 16, 17, 19, 20, 21, 22, 24, 28, 32, 35, 36, 37, 38, 39,
    42, 43, 44, 45, 47, 49, 50, 51, 52, 53, 55, 56, 57, 27, 41, 13, 13, 19, 20, 56, 4, 7, 8, 26,
    28, 29, 18, 53, 53, 13, 20, 4, 8, 9, 12, 13, 23, 54, 56, 7, 58, 25, 30, 46, 3, 13, 25, 56, 54,
    25, 41, 31, 13, 13, 8, 13, 13, 56, 56, 8, 54, 13, 20, 36, 48, 4, 40, 13, 56, 54, 13, 13, 26,
    28, 28, 29, 4, 54, 13, 13, 13, 13,
];
static yyr1: [i16; 77] = [
    0, 33, 34, 34, 35, 35, 35, 35, 35, 35, 35, 35, 35, 35, 36, 36, 37, 37, 38, 38, 38, 38, 38, 40,
    39, 41, 41, 42, 42, 42, 42, 42, 42, 43, 44, 44, 44, 44, 44, 44, 44, 44, 44, 45, 45, 46, 46, 47,
    47, 47, 48, 48, 49, 49, 49, 50, 51, 51, 52, 52, 52, 52, 52, 52, 53, 53, 54, 54, 54, 55, 55, 56,
    56, 56, 57, 58, 58,
];
static YYR2: [i16; 77] = [
    0, 2, 0, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 5, 3, 2, 2, 2, 1, 1, 3, 3, 0, 3, 1, 2, 1, 2, 2, 4, 3,
    2, 5, 3, 5, 1, 5, 2, 4, 2, 1, 3, 2, 3, 1, 1, 1, 1, 1, 1, 1, 3, 2, 2, 4, 2, 1, 4, 3, 2, 2, 3, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 1,
];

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
            match do_reduce(info, &mut stack, &mut vstack, $rule as usize) {
                Ok(v) => {
                    let lhs = (yyr1[$rule as usize] as i32) - YYNTOKENS;
                    let top = *stack.last().unwrap();
                    let i = yypgoto[lhs as usize] as i32 + top;
                    let goto = if i >= 0 && i <= YY_LAST && yycheck[i as usize] as i32 == top {
                        yytable[i as usize] as i32
                    } else {
                        yydefgoto[lhs as usize] as i32
                    };
                    enter_state!(goto, v);
                }
                Err(()) => return ParseOutcome::Abort,
            }
        }};
    }

    loop {
        let state = *stack.last().unwrap() as usize;
        let mut yyn = YYPACT[state] as i32;
        if yyn != -35 {
            if lookahead.is_none() {
                lookahead = Some(date_lex(info, input));
            }
            let tok = lookahead.as_ref().unwrap().tok;
            let tok = if tok <= T_EOF { T_EOF } else { tok };
            yyn += tok;
            if yyn >= 0 && yyn <= YY_LAST && yycheck[yyn as usize] as i32 == tok {
                let act = yytable[yyn as usize] as i32;
                if act > 0 {
                    let l = lookahead.take().unwrap();
                    enter_state!(act, l.num);
                    continue;
                }
                reduce!((-act) as usize);
                continue;
            }
        }
        let r = YYDEFACT[state] as usize;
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
) -> Result<i64, ()> {
    let len = YYR2[rule] as usize;
    let n = vstack.len();
    let sv = |k: usize| -> i64 {
        debug_assert!(len == 0 || (k >= 1 && k <= len), "rule {} ${}", rule, k);
        vstack[n - len + (k - 1)]
    };
    let mut yyval: i64 = if len > 0 { vstack[n - len] } else { 0 };
    match rule {
        1 | 2 | 3 | 13 | 25 | 26 | 36 | 45 | 46 | 49 | 51 | 52 | 57 | 71 | 72 | 73 => {}
        4 => {
            info.incr_flags(CLF_TIME)?;
        }
        5 => {
            info.incr_flags(CLF_ZONE)?;
        }
        6 => {
            info.incr_flags(CLF_HAVEDATE)?;
        }
        7 => {
            info.incr_flags(CLF_ORDINALMONTH)?;
            info.flags |= CLF_RELCONV;
        }
        8 => {
            info.incr_flags(CLF_DAYOFWEEK)?;
            info.flags |= CLF_RELCONV;
        }
        9 => {
            info.flags |= CLF_RELCONV;
        }
        10 => {
            info.incr_flags(CLF_ZONE)?;
        }
        11 => {
            info.incr_flags(CLF_TIME | CLF_HAVEDATE)?;
        }
        12 => {
            info.incr_flags(CLF_TIME | CLF_HAVEDATE)?;
            info.flags |= CLF_TREK;
        }
        14 => {
            info.date.hour = sv(1) as i32;
            info.date.minutes = sv(3) as i32;
            info.date.second_of_min = sv(5);
        }
        15 => {
            info.date.hour = sv(1) as i32;
            info.date.minutes = sv(3) as i32;
            info.date.second_of_min = 0;
        }
        16 => {
            info.date.hour = sv(1) as i32;
            info.date.minutes = 0;
            info.date.second_of_min = 0;
            info.meridian = mer_from(sv(2));
        }
        17 => {
            info.meridian = mer_from(sv(2));
        }
        18 => {
            info.timezone = sv(1);
            info.dst_mode = DstMode::On;
        }
        19 => {
            info.timezone = sv(1);
            info.dst_mode = DstMode::Off;
        }
        20 => {
            info.timezone = sv(1);
            info.dst_mode = DstMode::On;
        }
        21 => {
            let s = sv(2) as i32;
            let n3 = sv(3) as i32;
            let v = n3 % 100 + (n3 / 100) * 60;
            info.timezone = (sv(1) as i32).wrapping_sub(s.wrapping_mul(v)) as i64;
            info.dst_mode = DstMode::Off;
        }
        22 => {
            let s = sv(2) as i32;
            let n3 = sv(3) as i32;
            let v = n3.wrapping_mul(60);
            info.timezone = (sv(1) as i32).wrapping_sub(s.wrapping_mul(v)) as i64;
            info.dst_mode = DstMode::Off;
        }
        23 => {
            if !(info.digit_count == 4 || info.digit_count <= 2) {
                return Err(());
            }
        }
        24 => {
            if info.digit_count == 4 {
                let v = sv(2) as i32;
                let off = v % 100 + (v / 100) * 60;
                info.timezone = -(sv(1) as i32).wrapping_mul(off) as i64;
            } else {
                let v = sv(2) as i32;
                info.timezone = -(sv(1) as i32).wrapping_mul(v.wrapping_mul(60)) as i64;
            }
            info.dst_mode = DstMode::Off;
        }
        27 | 28 => {
            info.day_ordinal = 1;
            info.date.day_of_week = sv(1);
        }
        29 => {
            info.day_ordinal = sv(1);
            info.date.day_of_week = sv(2);
        }
        30 => {
            info.day_ordinal = (sv(1) as i32).wrapping_mul(sv(3) as i32) as i64;
            info.date.day_of_week = sv(4);
        }
        31 => {
            info.day_ordinal = (sv(1) as i32).wrapping_mul(sv(2) as i32) as i64;
            info.date.day_of_week = sv(3);
        }
        32 => {
            info.day_ordinal = 2;
            info.date.day_of_week = sv(2);
        }
        33 => {
            info.date.month = sv(3);
            info.date.day_of_month = sv(5);
            info.date.year = sv(1);
        }
        34 => {
            info.date.month = sv(1);
            info.date.day_of_month = sv(3);
        }
        35 => {
            info.date.month = sv(1);
            info.date.day_of_month = sv(3);
            info.date.year = sv(5);
        }
        37 => {
            info.date.day_of_month = sv(1);
            info.date.month = sv(3);
            info.date.year = sv(5);
        }
        38 => {
            info.date.month = sv(1);
            info.date.day_of_month = sv(2);
        }
        39 => {
            info.date.month = sv(1);
            info.date.day_of_month = sv(2);
            info.date.year = sv(4);
        }
        40 => {
            info.date.month = sv(2);
            info.date.day_of_month = sv(1);
        }
        41 => {
            info.date.month = 1;
            info.date.day_of_month = 1;
            info.date.year = 1970;
        }
        42 => {
            info.date.month = sv(2);
            info.date.day_of_month = sv(1);
            info.date.year = sv(3);
        }
        43 => {
            info.month_ordinal_incr = 1;
            info.month_ordinal = sv(2);
        }
        44 => {
            info.month_ordinal_incr = sv(2);
            info.month_ordinal = sv(3);
        }
        47 => {
            let v = sv(1);
            info.date.year = v / 10000;
            info.date.month = (v % 10000) / 100;
            info.date.day_of_month = v % 100;
        }
        48 => {
            let v = sv(1);
            info.date.year = v / 10000;
            info.date.month = (v % 10000) / 100;
            info.date.day_of_month = v % 100;
        }
        50 => {
            let v = sv(1);
            info.date.hour = (v / 10000) as i32;
            info.date.minutes = ((v % 10000) / 100) as i32;
            info.date.second_of_min = v % 100;
        }
        53 => {
            let d = sv(1);
            info.date.year = d / 10000;
            info.date.month = (d % 10000) / 100;
            info.date.day_of_month = d % 100;
            let t = sv(2);
            info.date.hour = (t / 10000) as i32;
            info.date.minutes = ((t % 10000) / 100) as i32;
            info.date.second_of_min = t % 100;
        }
        54 => {
            if info.digit_count != 4 {
                return Err(());
            }
            let d = sv(1);
            info.date.year = d / 10000;
            info.date.month = (d % 10000) / 100;
            info.date.day_of_month = d % 100;
            let t = sv(2);
            info.date.hour = (t / 100) as i32;
            info.date.minutes = (t % 100) as i32;
            info.date.second_of_min = 0;
        }
        55 => {
            let n = sv(2);
            info.date.year = n / 1000 + 2323 - 377;
            info.date.day_of_month = 1;
            info.date.month = 1;
            let leap = if (info.date.year % 4 == 0)
                && (info.date.year % 100 != 0 || info.date.year % 400 == 0)
            {
                1
            } else {
                0
            };
            info.rel_day += ((n % 1000) * (365 + leap)) / 1000;
            info.rel_seconds += sv(4) * (144 * 60);
            info.flags |= CLF_RELCONV;
        }
        56 => {
            info.rel_seconds *= -1;
            info.rel_month *= -1;
            info.rel_day *= -1;
        }
        58 => {
            rel_add(info, sv(1) * sv(3) * sv(4));
        }
        59 => {
            rel_add(info, sv(1) * sv(2) * sv(3));
        }
        60 => {
            rel_add(info, sv(1) * sv(2));
        }
        61 => {
            rel_add(info, sv(2));
        }
        62 => {
            rel_add(info, sv(2) * sv(3));
        }
        63 => {
            rel_add(info, sv(1));
        }
        64 => {
            yyval = -1;
        }
        65 => {
            yyval = 1;
        }
        66 | 69 => {
            info.rel_pointer = RelPtr::Seconds;
        }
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
                    info.date.hour = v as i32;
                    info.date.minutes = 0;
                } else {
                    info.date.hour = (v / 100) as i32;
                    info.date.minutes = (v % 100) as i32;
                }
                info.date.second_of_min = 0;
                info.meridian = Meridian::Mer24;
            }
        }
        75 => {
            yyval = Meridian::Mer24 as i64;
        }
        76 => {
            yyval = sv(1);
        }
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
    let mut hit: Option<usize> = None;
    for (i, slot) in state.slots.iter_mut().enumerate() {
        if slot.tz_key.as_deref() == Some(tz_key) && slot.changeover == GREGORIAN_CHANGE_JDN {
            hit = Some(i);
            break;
        }
    }
    match hit {
        Some(i) => {
            let slot = &mut state.slots[i];
            slot.tz_name = name.clone();
            slot.local_seconds = seconds + offset;
            slot.ranges = ranges;
            slot.tz_offset = offset;
        }
        None => {
            state.slots[1] = state.slots[0].clone();
            state.slots[0] = super::clock::TzCacheSlot {
                tz_key: Some(tz_key.to_string()),
                changeover: GREGORIAN_CHANGE_JDN,
                local_seconds: seconds + offset,
                ranges,
                tz_offset: offset,
                tz_name: name.clone(),
            };
        }
    }
    (offset, name)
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
    clock_gregorian_era_year_day(&mut f, changeover);
    clock_month_day(&mut f);
    clock_year_week_day(&mut f, changeover);
    f
}

/// ConvertLocalToUTC（tclClock.c:1859-1946）：localSeconds → seconds。
/// 两槽缓存面（范围内秒 = 槽偏移直用；同 localSeconds 但越界 = DST
/// 歧义对侧 → localSeconds 失效标记）。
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
    for slot in state.slots.iter() {
        if slot.tz_key.as_deref() == Some(tz_key) && slot.changeover == GREGORIAN_CHANGE_JDN {
            let seconds = fields.local_seconds - slot.tz_offset;
            if seconds >= slot.ranges.0 && seconds < slot.ranges.1 {
                fields.tz_offset = slot.tz_offset;
                fields.tz_name = slot.tz_name.clone();
                fields.seconds = seconds;
                return;
            }
            if fields.local_seconds == slot.local_seconds {
                fields.tz_offset = slot.tz_offset;
                fields.tz_name = slot.tz_name.clone();
                fields.seconds = seconds;
                fields.local_seconds = TCL_INV_SECONDS; // dstHole
                return;
            }
        }
    }
    let mut hit: Option<usize> = None;
    for (i, slot) in state.slots.iter_mut().enumerate() {
        if slot.tz_key.as_deref() == Some(tz_key) && slot.changeover == GREGORIAN_CHANGE_JDN {
            hit = Some(i);
            break;
        }
    }
    match tzr {
        TzRes::Utc => {
            fields.seconds = fields.local_seconds;
            fields.tz_offset = 0;
        }
        TzRes::LocaltimeC => {
            let second_of_day = fields.local_seconds.rem_euclid(SECONDS_PER_DAY);
            let jd = fields.local_seconds.div_euclid(SECONDS_PER_DAY) + JDN_POSIX_EPOCH;
            let mut tmp = ClockDateFields {
                julian_day: jd,
                ..Default::default()
            };
            clock_gregorian_era_year_day(&mut tmp, GREGORIAN_CHANGE_JDN);
            clock_month_day(&mut tmp);
            let secs = super::clock::local_from_civil(
                tmp.year,
                tmp.month,
                tmp.day_of_month,
                (second_of_day / 3600) % 24,
                (second_of_day / 60) % 60,
                second_of_day % 60,
            );
            fields.seconds = secs;
            fields.tz_offset = (fields.seconds - fields.local_seconds) as i64;
        }
        TzRes::Table(rows) => {
            // ConvertLocalToUTCUsingTable（have[] 收敛环 + rangesVal）。
            let mut have: Vec<(i64, String)> = Vec::new();
            let mut ranges: (i64, i64) = (i64::MIN, i64::MAX);
            let mut seconds = fields.local_seconds;
            let mut final_idx = 0usize;
            loop {
                let idx = match clock_lookup_last_transition(rows, seconds) {
                    Some(i) => i,
                    None => break,
                };
                let row_start = rows[idx].0;
                let next_start = rows.get(idx + 1).map(|r| r.0).unwrap_or(i64::MAX);
                ranges = (row_start, next_start);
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
                seconds = fields.local_seconds - offset;
            }
            let (final_offset, final_name) = if have.is_empty() {
                (0i64, String::new())
            } else {
                have[final_idx].clone()
            };
            fields.tz_offset = final_offset;
            fields.tz_name = final_name.clone();
            fields.seconds = fields.local_seconds - final_offset;
            if ranges.0 > fields.seconds || fields.seconds >= ranges.1 {
                fields.local_seconds = TCL_INV_SECONDS;
            }
            // 缓存更新（C：ltzoc in-place / 移槽两面）。
            match hit {
                Some(i) => {
                    let slot = &mut state.slots[i];
                    slot.tz_name = final_name;
                    slot.local_seconds = fields.local_seconds;
                    slot.ranges = ranges;
                    slot.tz_offset = final_offset;
                }
                None => {
                    state.slots[1] = state.slots[0].clone();
                    state.slots[0] = super::clock::TzCacheSlot {
                        tz_key: Some(tz_key.to_string()),
                        changeover: GREGORIAN_CHANGE_JDN,
                        local_seconds: fields.local_seconds,
                        ranges,
                        tz_offset: final_offset,
                        tz_name: final_name,
                    };
                }
            }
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

    if (stage & VALIDATE_S1) != 0 && (*opts_flags & VALIDATE_S1) != 0 {
        *opts_flags &= !VALIDATE_S1;
        if (info.flags & (CLF_YEAR | CLF_ISO8601YEAR)) != 0 {
            if (info.flags & CLF_ISO8601YEAR) != 0 {
                if info.date.iso8601_year < cfg.min_year || info.date.iso8601_year > cfg.max_year {
                    err = Some(ValidErr {
                        msg: "invalid iso year",
                        code: "iso year",
                    });
                }
            }
            if err.is_none() {
                if (info.flags & CLF_YEAR) != 0 {
                    if info.date.year < cfg.min_year || info.date.year > cfg.max_year {
                        err = Some(ValidErr {
                            msg: "invalid year",
                            code: "year",
                        });
                    }
                } else if (info.flags & CLF_ISO8601YEAR) != 0 {
                    info.date.year = info.date.iso8601_year;
                }
            }
            if err.is_none()
                && (info.flags & (CLF_ISO8601YEAR | CLF_YEAR)) == (CLF_ISO8601YEAR | CLF_YEAR)
                && info.date.year != info.date.iso8601_year
            {
                err = Some(ValidErr {
                    msg: "ambiguous year",
                    code: "year",
                });
            }
        }
        if err.is_none() && (info.flags & CLF_MONTH) != 0 {
            if info.date.month < 1 || info.date.month > 12 {
                err = Some(ValidErr {
                    msg: "invalid month",
                    code: "month",
                });
            }
        }
        if err.is_none() && (info.flags & CLF_ASSEMBLE_JULIANDAY) != 0 {
            clock_assemble_julian_day(info);
            info.flags &= !CLF_ASSEMBLE_JULIANDAY;
        }
        if err.is_none() && (info.flags & (CLF_DAYOFMONTH | CLF_DAYOFWEEK)) != 0 {
            if info.date.day_of_month < 1 || info.date.day_of_month > 31 {
                err = Some(ValidErr {
                    msg: "invalid day",
                    code: "day",
                });
            } else if (info.flags & CLF_MONTH) != 0 {
                let h = &HATH[clock_is_greg_leap(&info.date) as usize];
                if info.date.day_of_month > h[(info.date.month - 1) as usize] {
                    err = Some(ValidErr {
                        msg: "invalid day",
                        code: "day",
                    });
                }
            }
        }
        if err.is_none() && (info.flags & CLF_DAYOFYEAR) != 0 {
            let lim = DAYS_IN_PRIOR_MONTHS[clock_is_greg_leap(&info.date) as usize][12];
            if info.date.day_of_year < 1 || info.date.day_of_year > lim {
                err = Some(ValidErr {
                    msg: "invalid day of year",
                    code: "day of year",
                });
            }
        }
        if err.is_none()
            && (info.flags & (CLF_DAYOFYEAR | CLF_DAYOFMONTH | CLF_MONTH))
                == (CLF_DAYOFYEAR | CLF_DAYOFMONTH | CLF_MONTH)
        {
            let mut temp = info.date.clone();
            temp_cpy = Some(temp.clone());
            tcl_jd_from_era_year_day(&mut temp, GREGORIAN_CHANGE_JDN);
            if temp.julian_day != info.date.julian_day {
                err = Some(ValidErr {
                    msg: "ambiguous day",
                    code: "day",
                });
            }
        }
        if err.is_none() && (info.flags & CLF_TIME) != 0 {
            let max_h = if info.meridian == Meridian::Mer24 {
                23
            } else {
                12
            };
            if info.date.hour < 0 || info.date.hour > max_h {
                if info.meridian == Meridian::Mer24 && info.date.hour == 24 {
                    if info.date.minutes != 0 || info.date.second_of_min != 0 {
                        err = Some(ValidErr {
                            msg: "invalid time",
                            code: "time",
                        });
                    } else if (info.flags & CLF_DAYOFWEEK) != 0 {
                        info.date.day_of_week += 1;
                        if info.date.day_of_week > 7 {
                            info.date.day_of_week = 1;
                        }
                    }
                } else {
                    err = Some(ValidErr {
                        msg: "invalid time (hour)",
                        code: "hour",
                    });
                }
            }
            if err.is_none() && (info.date.minutes < 0 || info.date.minutes > 59) {
                err = Some(ValidErr {
                    msg: "invalid time (minutes)",
                    code: "minutes",
                });
            }
            if err.is_none()
                && (info.date.second_of_min < 0
                    || info.date.second_of_min > 59
                    || info.date.second_of_day <= -1)
            {
                err = Some(ValidErr {
                    msg: "invalid time",
                    code: "seconds",
                });
            }
        }
        if err.is_none() && ((stage & VALIDATE_S2) == 0 || (*opts_flags & VALIDATE_S2) == 0) {
            return Ok(());
        }
    }
    *opts_flags &= !VALIDATE_S2;
    if (info.flags & CLF_TIME) != 0 && info.date.local_seconds == TCL_INV_SECONDS {
        err = Some(ValidErr {
            msg: "invalid time (does not exist in this time-zone)",
            code: "out-of-time",
        });
    }
    if err.is_none() && (info.flags & CLF_DAYOFWEEK) != 0 {
        let mut temp = temp_cpy.take().unwrap_or_else(|| info.date.clone());
        clock_year_week_day(&mut temp, GREGORIAN_CHANGE_JDN);
        if temp.day_of_week != info.date.day_of_week {
            err = Some(ValidErr {
                msg: "invalid day of week",
                code: "day of week",
            });
        }
    }
    match err {
        None => Ok(()),
        Some(e) => {
            set_ec_elems(interp, &["CLOCK", "invInpStr", e.code]);
            Err(Error::Msg(format!(
                "unable to convert input string: {}",
                e.msg
            )))
        }
    }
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
    pub validate: bool,
    pub flags: i32,
}

/// 扫描引擎结果面。
pub(crate) enum ScanEngineFail {
    FreeParse,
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
                clock_gregorian_era_year_day(&mut info.date, GREGORIAN_CHANGE_JDN);
                clock_month_day(&mut info.date);
                clock_year_week_day(&mut info.date, GREGORIAN_CHANGE_JDN);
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
                clock_gregorian_era_year_day(&mut info.date, GREGORIAN_CHANGE_JDN);
                clock_month_day(&mut info.date);
                clock_year_week_day(&mut info.date, GREGORIAN_CHANGE_JDN);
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
                clock_gregorian_era_year_day(&mut nf, GREGORIAN_CHANGE_JDN);
                clock_month_day(&mut nf);
                clock_year_week_day(&mut nf, GREGORIAN_CHANGE_JDN);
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
    let mut info = DateInfo::new();
    // lastBase 面：同 tz 同秒免重查（免查即不触碰两槽缓存）。
    // lastBase 面：同 tz 同秒免重查（免查即不触碰两槽缓存）；
    // :localtime 不缓存（CLF_CTZ——env(TZ) 变更需重解析）。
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
        let msg = if (info.err_flags & CLF_HAVEDATE) != 0 {
            Some("more than one date in string")
        } else if (info.err_flags & CLF_TIME) != 0 {
            Some("more than one time of day in string")
        } else if (info.err_flags & CLF_ZONE) != 0 {
            Some("more than one time zone in string")
        } else if (info.err_flags & CLF_DAYOFWEEK) != 0 {
            Some("more than one weekday in string")
        } else if (info.err_flags & CLF_ORDINALMONTH) != 0 {
            Some("more than one ordinal month in string")
        } else {
            None
        };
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

fn st_table(spec: u8) -> Option<ScnTok> {
    let spec = match spec {
        b'e' => b'd',
        b'N' => b'm',
        b'B' => b'b',
        b'h' => b'b',
        b'k' => b'H',
        b'I' => b'H',
        b'l' => b'H',
        b'P' => b'p',
        b'A' => b'a',
        b'u' => b'a',
        b'w' => b'a',
        b'Z' => b'z',
        b'W' => b'U',
        other => other,
    };
    let (typ, flags, min, max, offs, parser, ch) = match spec {
        b'd' => (
            TokType::Int,
            CLF_DAYOFMONTH,
            1usize,
            2usize,
            FieldOff::DayOfMonth,
            ParserKind::Month,
            0,
        ),
        b'm' => (
            TokType::Int,
            CLF_MONTH,
            1,
            2,
            FieldOff::Month,
            ParserKind::Month,
            0,
        ),
        b'b' => (
            TokType::Parser,
            CLF_MONTH,
            0,
            0xffff,
            FieldOff::None,
            ParserKind::Month,
            0,
        ),
        b'y' => (
            TokType::Int,
            CLF_YEAR,
            1,
            2,
            FieldOff::Year,
            ParserKind::Month,
            0,
        ),
        b'Y' => (
            TokType::Int,
            CLF_YEAR | CLF_CENTURY,
            4,
            4,
            FieldOff::Year,
            ParserKind::Month,
            0,
        ),
        b'H' => (
            TokType::Int,
            CLF_TIME,
            1,
            2,
            FieldOff::Hour,
            ParserKind::Month,
            0,
        ),
        b'M' => (
            TokType::Int,
            CLF_TIME,
            1,
            2,
            FieldOff::Minutes,
            ParserKind::Month,
            0,
        ),
        b'S' => (
            TokType::Int,
            CLF_TIME,
            1,
            2,
            FieldOff::SecondOfMin,
            ParserKind::Month,
            0,
        ),
        b'p' => (
            TokType::Parser,
            0,
            0,
            0xffff,
            FieldOff::None,
            ParserKind::AmPm,
            0,
        ),
        b'J' => (
            TokType::Wide,
            CLF_JULIANDAY | CLF_SIGNED,
            1,
            0xffff,
            FieldOff::JulianDay,
            ParserKind::Month,
            0,
        ),
        b'j' => (
            TokType::Int,
            CLF_DAYOFYEAR,
            1,
            3,
            FieldOff::DayOfYear,
            ParserKind::Month,
            0,
        ),
        b'C' => (
            TokType::Int,
            CLF_CENTURY | CLF_ISO8601CENTURY,
            1,
            2,
            FieldOff::DateCentury,
            ParserKind::Month,
            0,
        ),
        b'g' => (
            TokType::Int,
            CLF_ISO8601YEAR,
            2,
            2,
            FieldOff::Iso8601Year,
            ParserKind::Month,
            0,
        ),
        b'G' => (
            TokType::Int,
            CLF_ISO8601YEAR | CLF_ISO8601CENTURY,
            4,
            4,
            FieldOff::Iso8601Year,
            ParserKind::Month,
            0,
        ),
        b'V' => (
            TokType::Int,
            CLF_ISO8601WEEK,
            1,
            2,
            FieldOff::Iso8601Week,
            ParserKind::Month,
            0,
        ),
        b'a' => (
            TokType::Parser,
            CLF_DAYOFWEEK,
            0,
            0xffff,
            FieldOff::None,
            ParserKind::DayOfWeek,
            0,
        ),
        b'z' => (
            TokType::Parser,
            CLF_OPTIONAL,
            0,
            0xffff,
            FieldOff::None,
            ParserKind::TimeZone,
            0,
        ),
        b'U' => (
            TokType::Int,
            CLF_OPTIONAL,
            1,
            2,
            FieldOff::None,
            ParserKind::Month,
            0,
        ),
        b's' => (
            TokType::Wide,
            CLF_POSIXSEC | CLF_SIGNED,
            1,
            0xffff,
            FieldOff::Seconds,
            ParserKind::Month,
            0,
        ),
        b'n' => (
            TokType::Char,
            0,
            1,
            1,
            FieldOff::None,
            ParserKind::Month,
            b'\n',
        ),
        b't' => (
            TokType::Char,
            0,
            1,
            1,
            FieldOff::None,
            ParserKind::Month,
            b'\t',
        ),
        b'Q' => (
            TokType::Parser,
            CLF_LOCALSEC,
            16,
            30,
            FieldOff::None,
            ParserKind::StarDate,
            0,
        ),
        _ => return None,
    };
    Some(ScnTok {
        typ,
        flags,
        min_size: min,
        max_size: max,
        offs,
        parser,
        ch,
        word: (0, 0),
        look_ah_min: 0,
        look_ah_max: 0,
        look_ah_tok: 0,
        end_distance: 0,
    })
}

fn et_table(spec: u8) -> Option<ScnTok> {
    let (typ, flags, min, max, offs, parser) = match spec {
        b'E' => (
            TokType::Parser,
            0,
            0usize,
            0xffffusize,
            FieldOff::Year,
            ParserKind::LocaleERA,
        ),
        b'J' => (
            TokType::Parser,
            CLF_JULIANDAY | CLF_SIGNED,
            1,
            0xffff,
            FieldOff::None,
            ParserKind::Jdn,
        ),
        b'j' => (
            TokType::Parser,
            CLF_JULIANDAY | CLF_SIGNED,
            1,
            0xffff,
            FieldOff::None,
            ParserKind::Jdn,
        ),
        b'y' => (
            TokType::Parser,
            0,
            0,
            0xffff,
            FieldOff::None,
            ParserKind::ListMatcher,
        ),
        b's' => (
            TokType::Wide,
            CLF_LOCALSEC | CLF_SIGNED,
            1,
            0xffff,
            FieldOff::LocalSeconds,
            ParserKind::Month,
        ),
        _ => return None,
    };
    let offs = if spec == b'j' { FieldOff::None } else { offs };
    Some(ScnTok {
        typ,
        flags,
        min_size: min,
        max_size: max,
        offs,
        parser,
        ch: spec,
        word: (0, 0),
        look_ah_min: 0,
        look_ah_max: 0,
        look_ah_tok: 0,
        end_distance: 0,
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
    Some(ScnTok {
        typ: TokType::Parser,
        flags,
        min_size: 0,
        max_size: 0xffff,
        offs,
        parser: if spec == b'u' {
            ParserKind::DayOfWeek
        } else {
            ParserKind::ListMatcher
        },
        ch: spec,
        word: (0, 0),
        look_ah_min: 0,
        look_ah_max: 0,
        look_ah_tok: 0,
        end_distance: 0,
    })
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
        toks.push(ScnTok {
            typ: TokType::Word,
            flags: 0,
            min_size: 1,
            max_size: 1,
            offs: FieldOff::None,
            parser: ParserKind::Month,
            ch: 0,
            word: (p, p),
            look_ah_min: 0,
            look_ah_max: 0,
            look_ah_tok: 0,
            end_distance: 0,
        });
        toks.len() - 1
    }
    while p < e {
        if fmt[p] == b'%' {
            if p + 1 >= e {
                let idx = word_tok_slot(&mut toks, p);
                let _ = idx;
                p += 1;
                while p < e && fmt[p] != b'%' {
                    if is_space_c(fmt[p]) {
                        space_count += 1;
                    }
                    p += 1;
                }
                toks.last_mut().unwrap().word.1 = p;
                continue;
            }
            p += 1;
            match fmt[p] {
                b'%' => {
                    toks.push(ScnTok {
                        typ: TokType::Word,
                        flags: 0,
                        min_size: 1,
                        max_size: 1,
                        offs: FieldOff::None,
                        parser: ParserKind::Month,
                        ch: 0,
                        word: (p, p + 1),
                        look_ah_min: 0,
                        look_ah_max: 0,
                        look_ah_tok: 0,
                        end_distance: 0,
                    });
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
                    p -= 1;
                    let idx = word_tok_slot(&mut toks, p);
                    let _ = idx;
                    p += 1;
                    while p < e && fmt[p] != b'%' {
                        if is_space_c(fmt[p]) {
                            space_count += 1;
                        }
                        p += 1;
                    }
                    toks.last_mut().unwrap().word.1 = p;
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
                        p -= 1;
                        let idx = word_tok_slot(&mut toks, p);
                        let _ = idx;
                        p += 1;
                        while p < e && fmt[p] != b'%' {
                            if is_space_c(fmt[p]) {
                                space_count += 1;
                            }
                            p += 1;
                        }
                        toks.last_mut().unwrap().word.1 = p;
                        continue;
                    }
                },
            }
        } else if is_space_c(fmt[p]) {
            let st = p;
            while p < e && is_space_c(fmt[p]) {
                p += 1;
            }
            toks.push(ScnTok {
                typ: TokType::Space,
                flags: 0,
                min_size: 1,
                max_size: 1,
                offs: FieldOff::None,
                parser: ParserKind::Month,
                ch: 0,
                word: (st, p),
                look_ah_min: 0,
                look_ah_max: 0,
                look_ah_tok: 0,
                end_distance: 0,
            });
            space_count += 1;
            continue;
        } else {
            let idx = word_tok_slot(&mut toks, p);
            let _ = idx;
            p += 1;
            while p < e && fmt[p] != b'%' {
                if is_space_c(fmt[p]) {
                    space_count += 1;
                }
                p += 1;
            }
            toks.last_mut().unwrap().word.1 = p;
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
fn determine_greedy_len(
    toks: &[ScnTok],
    fmt: &[u8],
    ti: usize,
    input: &[u8],
    from: usize,
    date_end: usize,
    space_count: i64,
    strict: bool,
) -> (usize, usize) {
    let tok = &toks[ti];
    let mut min_len = tok.min_size;
    let mut end = date_end;
    let mut p = from + min_len;
    if ti + 1 < toks.len() {
        let dist = tok.end_distance.saturating_add(space_count.max(0) as usize);
        end = end.saturating_sub(dist);
        p = find_token_begin(input, fmt, p.min(end), end, &toks[ti + 1], strict);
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
                    let f = find_token_begin(input, fmt, pp.min(ee), ee, &toks[la_i], strict);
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
fn find_token_begin(
    input: &[u8],
    fmt: &[u8],
    mut p: usize,
    end: usize,
    tok: &ScnTok,
    strict: bool,
) -> usize {
    if p < end {
        match tok.typ {
            TokType::Int | TokType::Wide => {
                if !strict {
                    while p < end && !input[p].is_ascii_digit() && !is_space_c(input[p]) {
                        p += utf_next(input, p);
                    }
                } else {
                    while p < end && !input[p].is_ascii_digit() {
                        p += utf_next(input, p);
                    }
                }
                return p.min(end);
            }
            TokType::Word => {
                let c = fmt.get(tok.word.0).copied().unwrap_or(0);
                return find_char(input, p, end, c, strict);
            }
            TokType::Space => {
                while p < end && !is_space_c(input[p]) {
                    p += utf_next(input, p);
                }
                return p.min(end);
            }
            TokType::Char => {
                return find_char(input, p, end, tok.ch, strict);
            }
            TokType::Parser => {}
        }
    }
    p
}

fn find_char(input: &[u8], mut p: usize, end: usize, c: u8, strict: bool) -> usize {
    if !strict {
        while p < end && input[p] != c && !is_space_c(input[p]) {
            p += utf_next(input, p);
        }
    } else {
        while p < end && input[p] != c {
            p += utf_next(input, p);
        }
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
    let mut info = DateInfo::new();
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

    let mut tzr = tzr0.clone();
    let mut tz_key = tz_key0.to_string();
    let mut gmt_literal = gmt_literal0;
    let mut opts_flags = opts.flags;
    let mut overflow: Option<ScanEngineFail> = None;

    let input_b = input.as_bytes();
    let fmt_b = fmt.as_bytes();
    let strict = false;
    let mut p = 0usize;
    let mut end = input_b.len();
    if strict {
        while p < end && is_space_c(input_b[p]) {
            p += 1;
        }
    }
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
        if !strict
            && tok.typ != TokType::Space
            && tok.typ != TokType::Word
            && tok.typ != TokType::Char
        {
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
                let (_min_len, size) = determine_greedy_len(
                    &toks,
                    fmt_b,
                    ti,
                    input_b,
                    info.date_input,
                    end,
                    space_count,
                    strict,
                );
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
                if tok.typ == TokType::Int {
                    match str_to_int(seg, sign) {
                        Some(v) => {
                            set_int_field(&mut info, tok.offs, v as i64);
                        }
                        None => {
                            overflow = Some(ScanEngineFail::TooLarge);
                            break 'scan;
                        }
                    }
                } else {
                    match str_to_wide_signed(seg, sign) {
                        Some(v) => {
                            set_wide_field(&mut info, tok.offs, v);
                        }
                        None => {
                            overflow = Some(ScanEngineFail::TooLarge);
                            break 'scan;
                        }
                    }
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
                    strict,
                    cfg,
                    state,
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
                let x = find_word_end(tok, fmt_b, cur_pos, input_b, end);
                match x {
                    Some(x) => cur_pos = x,
                    None => return Err(ScanEngineFail::Mismatch),
                }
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
    if cur_pos < end {
        if !strict && is_space_c(input_b[cur_pos]) {
            cur_pos += 1;
            while cur_pos < end && is_space_c(input_b[cur_pos]) {
                cur_pos += 1;
            }
        }
        if cur_pos < end {
            return Err(ScanEngineFail::Mismatch);
        }
    }
    while ti < toks.len() {
        let tok = &toks[ti];
        if !strict && tok.typ == TokType::Space {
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
                if (flags & CLF_ISO8601YEAR) == 0 {
                    flags &= !CLF_ISO8601WEEK;
                }
            } else if fm == CLF_DAYOFYEAR {
                if (flags & CLF_ISO8601YEAR) == 0 {
                    flags &= !CLF_ISO8601WEEK;
                }
            } else if fm == (CLF_MONTH | CLF_DAYOFYEAR | CLF_DAYOFMONTH)
                || fm == (CLF_MONTH | CLF_DAYOFMONTH)
                || fm == CLF_DAYOFMONTH
            {
                if (flags & CLF_ISO8601YEAR) == 0 {
                    flags &= !CLF_ISO8601WEEK;
                }
            } else if fm == 0 && (flags & CLF_DAYOFWEEK) != 0 {
                flags |= CLF_ISO8601WEEK;
            }
            if (flags & CLF_ISO8601WEEK) != 0
                && (((flags & (CLF_YEAR | CLF_DAYOFYEAR)) == (CLF_YEAR | CLF_DAYOFYEAR))
                    || ((flags & (CLF_YEAR | CLF_DAYOFMONTH | CLF_MONTH))
                        == (CLF_YEAR | CLF_DAYOFMONTH | CLF_MONTH)))
            {
                if (flags & CLF_ISO8601CENTURY) == 0 && (flags & CLF_CENTURY) != 0 {
                    flags &= !CLF_ISO8601WEEK;
                } else if (flags & CLF_ISO8601YEAR) == 0 {
                    flags &= !CLF_ISO8601WEEK;
                }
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

fn str_to_wide_signed(p: &[u8], sign: i32) -> Option<i64> {
    str_to_wide(p, sign)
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

const MONTHS_FULL_DEF: [&str; 12] = [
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
const MONTHS_ABBREV_DEF: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const DAYS_ABBREV_DEF: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const DAYS_FULL_DEF: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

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
    strict: bool,
    _cfg: &ClockConfig,
    _state: &mut super::clock::TzState,
) -> Result<(), ParseRet> {
    let tok = &toks[ti];
    match tok.parser {
        ParserKind::Month => {
            let (min_len, max_len) = determine_greedy_len(
                toks,
                fmt,
                ti,
                input,
                info.date_input,
                end,
                space_count,
                strict,
            );
            let mut words: Vec<(String, i64)> = Vec::new();
            if let Some(l) = ldata {
                if let Some(v) = &l.months_full {
                    for (i, w) in v.iter().enumerate() {
                        if !w.is_empty() {
                            words.push((w.to_lowercase(), i as i64 + 1));
                        }
                    }
                }
                if let Some(v) = &l.months_abbrev {
                    for (i, w) in v.iter().enumerate() {
                        if !w.is_empty() {
                            words.push((w.to_lowercase(), i as i64 + 1));
                        }
                    }
                }
            } else {
                for (i, w) in MONTHS_FULL_DEF.iter().enumerate() {
                    words.push((w.to_lowercase(), i as i64 + 1));
                }
                for (i, w) in MONTHS_ABBREV_DEF.iter().enumerate() {
                    words.push((w.to_lowercase(), i as i64 + 1));
                }
            }
            match tree_search(&words, input, info.date_input, min_len, max_len) {
                Some((v, l)) => {
                    info.date.month = v;
                    info.date_input += l;
                    Ok(())
                }
                None => Err(ParseRet::NotMatch),
            }
        }
        ParserKind::DayOfWeek => {
            let (min_len, max_len) = determine_greedy_len(
                toks,
                fmt,
                ti,
                input,
                info.date_input,
                end,
                space_count,
                strict,
            );
            let cur_tok = fmt.get(tok.word.0).copied().unwrap_or(0);
            let is_a = cur_tok == b'a' || cur_tok == b'A';
            if !is_a && ((min_len <= 1 && max_len >= 1) || tok.ch == b'u' || tok.ch == b'w') {
                let mut val: i64 = -1;
                if tok.ch != b'u' && tok.ch != b'w' {
                    if input[info.date_input].is_ascii_digit() {
                        val = (input[info.date_input] - b'0') as i64;
                    }
                } else {
                    let words = numerals_words(ldata);
                    match tree_search(&words, input, info.date_input, min_len, max_len) {
                        Some((v, l)) => {
                            val = v - 1;
                            info.date_input += l;
                        }
                        None => return Err(ParseRet::NotMatch),
                    }
                }
                if val == -1 {
                    return Err(ParseRet::NotMatch);
                }
                if val == 0 {
                    val = 7;
                }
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
            let mut words: Vec<(String, i64)> = Vec::new();
            if let Some(l) = ldata {
                if let Some(v) = &l.days_abbrev {
                    for (i, w) in v.iter().enumerate() {
                        if !w.is_empty() {
                            words.push((w.to_lowercase(), i as i64 + 1));
                        }
                    }
                }
                if let Some(v) = &l.days_full {
                    for (i, w) in v.iter().enumerate() {
                        if !w.is_empty() {
                            words.push((w.to_lowercase(), i as i64 + 1));
                        }
                    }
                }
            } else {
                for (i, w) in DAYS_ABBREV_DEF.iter().enumerate() {
                    words.push((w.to_lowercase(), i as i64 + 1));
                }
                for (i, w) in DAYS_FULL_DEF.iter().enumerate() {
                    words.push((w.to_lowercase(), i as i64 + 1));
                }
            }
            match tree_search(&words, input, info.date_input, min_len, max_len) {
                Some((v, l)) => {
                    let val = if v == 1 { 7 } else { v - 1 };
                    info.date.day_of_week = val;
                    info.date_input += l;
                    Ok(())
                }
                None => Err(ParseRet::NotMatch),
            }
        }
        ParserKind::AmPm => {
            let (min_len, max_len) = determine_greedy_len(
                toks,
                fmt,
                ti,
                input,
                info.date_input,
                end,
                space_count,
                strict,
            );
            let am = ldata
                .and_then(|l| l.am.clone())
                .unwrap_or_else(|| "am".to_string());
            let pm = ldata
                .and_then(|l| l.pm.clone())
                .unwrap_or_else(|| "pm".to_string());
            match obj_list_search(&[&am, &pm], input, info.date_input, min_len, max_len) {
                Some((val, l)) => {
                    info.meridian = if val == 0 { Meridian::Am } else { Meridian::Pm };
                    info.date_input += l;
                    Ok(())
                }
                None => Err(ParseRet::NotMatch),
            }
        }
        ParserKind::LocaleERA => {
            let (min_len, max_len) = determine_greedy_len(
                toks,
                fmt,
                ti,
                input,
                info.date_input,
                end,
                space_count,
                strict,
            );
            let bce = ldata
                .and_then(|l| l.bce.clone())
                .unwrap_or_else(|| "B.C.E.".to_string());
            let ce = ldata
                .and_then(|l| l.ce.clone())
                .unwrap_or_else(|| "C.E.".to_string());
            let bce2 = "b.c.e.";
            let ce2 = "c.e.";
            let bce3 = "b.c.";
            let ce3 = "a.d.";
            match obj_list_search(
                &[&bce, &ce, bce2, ce2, bce3, ce3],
                input,
                info.date_input,
                min_len,
                max_len,
            ) {
                Some((val, l)) => {
                    if val & 1 == 1 {
                        info.date.bce = false;
                        info.date_flags &= !CLF_BCE;
                    } else {
                        info.date.bce = true;
                        info.date_flags |= CLF_BCE;
                    }
                    info.date_input += l;
                    Ok(())
                }
                None => Err(ParseRet::NotMatch),
            }
        }
        ParserKind::ListMatcher => {
            let (min_len, max_len) = determine_greedy_len(
                toks,
                fmt,
                ti,
                input,
                info.date_input,
                end,
                space_count,
                strict,
            );
            let words = numerals_words(ldata);
            match tree_search(&words, input, info.date_input, min_len, max_len) {
                Some((v, l)) => {
                    let val = v - 1;
                    if !matches!(tok.offs, FieldOff::None) {
                        set_int_field(info, tok.offs, val);
                    }
                    info.date_input += l;
                    Ok(())
                }
                None => Err(ParseRet::NotMatch),
            }
        }
        ParserKind::Jdn => {
            let (min_len, max_len) = determine_greedy_len(
                toks,
                fmt,
                ti,
                input,
                info.date_input,
                end,
                space_count,
                strict,
            );
            let _ = min_len;
            let astro = tok.ch == b'j';
            let mut q = info.date_input;
            let e = (info.date_input + max_len).min(end);
            if q >= e {
                return Err(ParseRet::NotMatch);
            }
            let mut sign = 1i64;
            if input[q] == b'+' || input[q] == b'-' {
                if input[q] == b'-' {
                    sign = -1;
                }
                q += 1;
            }
            let s = q;
            while q < e && input[q].is_ascii_digit() {
                q += 1;
            }
            let int_jd = match str_to_wide_signed(&input[s..q], sign as i32) {
                Some(v) => v,
                None => return Err(ParseRet::NotMatch),
            };
            info.date_input = q;
            if q >= e || input[q] != b'.' {
                if astro {
                    info.date.second_of_day = 43200;
                    info.date.julian_day = int_jd;
                    info.date.seconds = -JULIAN_SEC_POSIX_EPOCH + SECONDS_PER_DAY * int_jd + 43200;
                    info.flags |= CLF_POSIXSEC;
                    return Ok(());
                }
                info.date.julian_day = int_jd;
                return Ok(());
            }
            q += 1;
            let s2 = q;
            let mut div: i64 = 1;
            while q < e && input[q].is_ascii_digit() {
                div *= 10;
                q += 1;
            }
            let fract = match str_to_int(&input[s2..q], 1) {
                Some(v) => v as i64,
                None => return Err(ParseRet::NotMatch),
            };
            info.date_input = q;
            let mut fract_jd = if astro { 43200i64 } else { 0 } + SECONDS_PER_DAY * fract / div;
            let mut int_jd = int_jd;
            if fract_jd >= SECONDS_PER_DAY {
                fract_jd %= SECONDS_PER_DAY;
                int_jd += 1;
            }
            info.date.second_of_day = fract_jd;
            info.date.julian_day = int_jd;
            info.date.seconds = -JULIAN_SEC_POSIX_EPOCH + SECONDS_PER_DAY * int_jd + fract_jd;
            info.flags |= CLF_POSIXSEC;
            Ok(())
        }
        ParserKind::TimeZone => {
            let (min_len, max_len) = determine_greedy_len(
                toks,
                fmt,
                ti,
                input,
                info.date_input,
                end,
                space_count,
                strict,
            );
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
                let mut mlen = max_len;
                if mlen > 9 {
                    mlen = 9;
                }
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
                let mut mlen = max_len;
                if mlen > 4 {
                    mlen = 4;
                }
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
            let tzname = tz.clone();
            if let Err(e) = interp.eval(&format!(
                "::tcl::clock::SetupTimeZone {}",
                crate::value::tcl_quote(&tzname)
            )) {
                return Err(ParseRet::Error(ScanEngineFail::Propagate(e)));
            }
            let rows = super::clock::tz_table(interp, tzname.trim_start_matches(':'));
            *tzr = if rows.is_empty() {
                TzRes::LocaltimeC
            } else {
                TzRes::Table(rows)
            };
            *tz_key = tzname.clone();
            *gmt_literal = tzname.eq_ignore_ascii_case(":gmt");
            info.date_input = q;
            Ok(())
        }
        ParserKind::StarDate => {
            let (min_len, max_len) = determine_greedy_len(
                toks,
                fmt,
                ti,
                input,
                info.date_input,
                end,
                space_count,
                strict,
            );
            let _ = min_len;
            let mut q = info.date_input;
            let e = (info.date_input + max_len).min(end);
            let pref = b"stardate ";
            if e - q < 9 {
                return Err(ParseRet::NotMatch);
            }
            if input[q..q + 9].to_ascii_lowercase() != pref {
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
            while q < e && input[q].is_ascii_digit() {
                q += 1;
            }
            if q >= e || q - s < 4 {
                return Err(ParseRet::NotMatch);
            }
            let year = match str_to_int(&input[s..q - 3], 1) {
                Some(v) => v as i64,
                None => return Err(ParseRet::NotMatch),
            };
            let fract_year = match str_to_int(&input[q - 3..q], 1) {
                Some(v) => v as i64,
                None => return Err(ParseRet::NotMatch),
            };
            if q >= e || input[q] != b'.' {
                return Err(ParseRet::NotMatch);
            }
            q += 1;
            let s2 = q;
            let mut fract_day_div: i64 = 1;
            while q < e && input[q].is_ascii_digit() {
                fract_day_div *= 10;
                q += 1;
            }
            let fract_day = match str_to_int(&input[s2..q], 1) {
                Some(v) => v as i64,
                None => return Err(ParseRet::NotMatch),
            };
            info.date_input = q;
            let mut f = ClockDateFields {
                year: year + 1946,
                ..Default::default()
            };
            f.bce = false;
            f.bgreg = false;
            let leap = if f.year % 4 == 0 && (f.year % 100 != 0 || f.year % 400 == 0) {
                366i64
            } else {
                365i64
            };
            // C :940-948：乘后取整 + 积的千分位四舍五入（fractYear
            // *= 366 先于 /1000——round-up 面在积上判定）。
            let prod = fract_year * leap;
            f.day_of_year = prod / 1000 + 1;
            if prod % 1000 >= 500 {
                f.day_of_year += 1;
            }
            tcl_jd_from_era_year_day(&mut f, GREGORIAN_CHANGE_JDN);
            info.date.year = f.year;
            info.date.bce = false;
            info.date.bgreg = f.bgreg;
            info.date.day_of_year = f.day_of_year;
            info.date.julian_day = f.julian_day;
            info.date.local_seconds = -210866803200i64
                + SECONDS_PER_DAY * f.julian_day
                + SECONDS_PER_DAY * fract_day / fract_day_div;
            info.flags |= CLF_LOCALSEC;
            Ok(())
        }
    }
}
