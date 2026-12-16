//! Clock commands: clock seconds/clicks/microseconds/milliseconds/format/scan/add.
//!
//! D-25（2026-11-06）：`clock add` 落地 + `-timezone` 解析（format/scan/add
//! 共用；unix 下经 libc TZ/localtime_r/mktime，zoneinfo 文件与 tclsh 同源
//! ——实测 tclsh 的 -timezone 输出与 `TZ=<zone> date` 逐字一致）。
//! 自由格式 `clock scan`（"next Friday"/相对短语）仍是残差。

#![allow(dead_code)]
// Retained legacy free-format scanner surface alongside the clock_date port.

use crate::error::{Error, Result};
use crate::interp::commands::list::set_error_code;
use crate::interp::error_code as ec;
use crate::interp::Interp;
use crate::value::Value;
use core::fmt::Write as _;

/// 时钟选项/单位错配的错误出口（冷路径）：errorCode + 消息一体构造。
/// `#[cold]` 标注使其豁免循环内 `format!` 的 PERF012——这些路径一次即
/// 退出循环，不构成热径分配。消息/ec 字节 = oracle 钉形（2026-12-09）：
/// add 选项错 `bad option "<w>": must be -gmt, -locale, or -timezone`
/// （冒号 + 牛津逗号）+ CLOCK badOption；单位错 `bad unit "<u>": must
/// be years, months, week, weeks, days, weekdays, hours, minutes, or
/// seconds` + **TCL LOOKUP INDEX unit**（非 CLOCK badUnit——oracle
/// a-badunit 钉形）。
#[cold]
fn clock_bad_option_err(interp: &mut Interp, w: &str, tail: &str) -> Error {
    super::clock_date::set_ec_elems(interp, &["CLOCK", "badOption", w]);
    Error::Msg(format!("bad option \"{w}\"{tail}"))
}

/// 重复选项（ClockParseFmtScnArgs 的 doubly present 面——oracle optpfx
/// 探针 2026-12-09：`-gmt 1 -gmt 1` → `bad option "-gmt": doubly
/// present` + CLOCK badOption -gmt）。
#[cold]
fn clock_bad_opt_dup(interp: &mut Interp, w: &str) -> Error {
    super::clock_date::set_ec_elems(interp, &["CLOCK", "badOption", w]);
    Error::Msg(format!("bad option \"{}\": doubly present", w))
}

/// ClockParseFmtScnArgs 的选项词解析（9.1）：Tcl_GetIndexFromObj 唯一
/// 前缀匹配（"-g" ≡ -gmt、"-timez" ≡ -timezone）；未命中/歧义 = bad
/// option ": must be <list>"（冒号形）。
fn clock_match_option(interp: &mut Interp, options: &[&str], w: &str, list: &str) -> Result<usize> {
    if let Some(k) = options.iter().position(|o| *o == w) {
        return Ok(k);
    }
    let hits: Vec<usize> = options
        .iter()
        .enumerate()
        .filter(|(_, o)| o.starts_with(w))
        .map(|(k, _)| k)
        .collect();
    if let [one] = hits.as_slice() {
        return Ok(*one);
    }
    Err(clock_bad_option_err(interp, w, list))
}

#[cold]
fn clock_bad_unit_err(interp: &mut Interp, unit: &str) -> Error {
    set_error_code(interp, &ec::lookup_index_unit(&unit));
    Error::Msg(format!(
        "bad unit \"{unit}\": must be years, months, week, weeks, days, weekdays, hours, minutes, or seconds"
    ))
}

/// clock ensemble 成员（tclClockImplMap 恰 8——tclClock.c:139-150；
/// helper 名（catch/getenv/GetDateFields/…）不是 ensemble 成员，仅
/// ::tcl::clock::<name> 直调形可达——oracle `clock catch` = unknown or
/// ambiguous，clock_ensemble_surface 探针钉形 2026-12-09）。
const CLOCK_ENSEMBLE_WORDS: [&str; 8] = [
    "add",
    "clicks",
    "format",
    "microseconds",
    "milliseconds",
    "monotonic",
    "scan",
    "seconds",
];
const CLOCK_ENSEMBLE_LIST: &str =
    "add, clicks, format, microseconds, milliseconds, monotonic, scan, or seconds";

/// errorCode 逐元素列表（转发 clock_date 的实现——scan/format 共用）。
pub(crate) fn set_ec_elems(interp: &mut Interp, elems: &[&str]) {
    super::clock_date::set_ec_elems(interp, elems);
}

pub fn cmd_clock(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(Error::wrong_args_with_usage(
            "clock",
            2,
            args.len(),
            "subcommand ?arg ...?",
        ));
    }

    let invoked = args[0].as_str();
    // ::tcl::clock::<name> 直调形（ns-split 转发器——T10）：恰 14 词，
    // 精确名（拆分命令无前缀解析）。ensemble 形：恰 8 词 + 唯一前缀。
    // 判定按**顶层注册名**（"clock"/"::clock"）而非调用原形——C2 裸名
    // 律下转发器携 bare 调用名进入（`namespace eval ::tcl::clock
    // {catch …}`→invoked="catch"；ns_split_barename deep-catch 钉形）。
    let ns_form = !matches!(invoked, "clock" | "::clock");
    let subcmd = args[1].as_str();
    if ns_form {
        match subcmd {
            "seconds" => clock_read_arity(interp, args, "clock seconds", clock_seconds),
            "monotonic" => clock_read_arity(interp, args, "clock monotonic", || {
                Ok(Value::from_int(monotonic_us()))
            }),
            "clicks" => clock_clicks(interp, args),
            "microseconds" => {
                clock_read_arity(interp, args, "clock microseconds", clock_microseconds)
            }
            "milliseconds" => {
                clock_read_arity(interp, args, "clock milliseconds", clock_milliseconds)
            }
            "format" => clock_format(interp, args),
            "scan" => clock_scan(interp, args),
            "add" => clock_add(interp, args),
            "getenv" => clock_getenv(interp, args),
            "catch" => clock_catch(interp, args),
            "ConvertLocalToUTC" => clock_convert_local_to_utc(interp, args),
            "GetDateFields" => clock_get_date_fields(interp, args),
            "GetJulianDayFromEraYearMonthDay" => clock_jd_monthday_cmd(interp, args),
            "GetJulianDayFromEraYearWeekDay" => clock_jd_weekday_cmd(interp, args),
            // 直调形是精确名（在册校验在转发器；此臂防御性）。
            _ => Err(Error::InvalidCommand {
                name: invoked.to_string(),
            }),
        }
    } else {
        match resolve_subcommand(subcmd) {
            Some("seconds") => clock_read_arity(interp, args, "clock seconds", clock_seconds),
            // X13/timer 族（oracle 钉形 2026-12-07）：`clock monotonic` =
            // 单调微秒（自启动；tclTimer 内部比较的钟源——timer.test 的
            // 溢出界构造依赖它）。
            Some("monotonic") => clock_read_arity(interp, args, "clock monotonic", || {
                Ok(Value::from_int(monotonic_us()))
            }),
            Some("clicks") => clock_clicks(interp, args),
            Some("microseconds") => {
                clock_read_arity(interp, args, "clock microseconds", clock_microseconds)
            }
            Some("milliseconds") => {
                clock_read_arity(interp, args, "clock milliseconds", clock_milliseconds)
            }
            Some("format") => clock_format(interp, args),
            Some("scan") => clock_scan(interp, args),
            Some("add") => clock_add(interp, args),
            _ => {
                // tclsh：Tcl_GetIndexFromObj 的未知/歧义消息 + 子命令码。
                set_error_code(interp, &ec::lookup_subcommand(&subcmd));
                Err(Error::Msg(format!(
                    "unknown or ambiguous subcommand \"{}\": must be {}",
                    subcmd, CLOCK_ENSEMBLE_LIST
                )))
            }
        }
    }
}

/// 读数族 arity 守卫（oracle：`clock seconds x` → should be "clock
/// seconds" + TCL WRONGARGS——ClockSecondsObjCmd 的 WrongNumArgs 面）。
fn clock_read_arity(
    interp: &mut Interp,
    args: &[Value],
    usage: &str,
    f: impl FnOnce() -> Result<Value>,
) -> Result<Value> {
    if args.len() != 2 {
        // C 字面头（WrongNumArgs index 0 固定文本——ns 直调形也嵌 "clock
        // seconds" 而非调用原形；oracle 钉形 2026-12-09）。Msg 形避开
        // D1 EnsRewrite 的头改写；Msg wrong-#-args 前缀 → ec TCL
        // WRONGARGS（error.rs 形状识别）。
        return Err(usage_err(interp, usage.to_string(), None));
    }
    f()
}

/// 子命令词：精确名优先，否则唯一前缀（tclsh Tcl_GetIndexFromObj 语义）。
/// 词表 = ensemble 恰 8 成员（tclClockImplMap；CLOCK_ENSEMBLE_WORDS）。
fn resolve_subcommand(word: &str) -> Option<&'static str> {
    const LIST: [&str; 8] = CLOCK_ENSEMBLE_WORDS;
    if let Some(exact) = LIST.iter().find(|s| **s == word) {
        return Some(exact);
    }
    let mut hits = LIST.iter().filter(|s| s.starts_with(word));
    let first = hits.next()?;
    if hits.next().is_some() {
        return None; // 歧义（"s"）——tclsh 报 unknown or ambiguous
    }
    Some(first)
}

/// `::tcl::clock::getenv name` — ClockGetenvObjCmd 对应物（tclClock.c
/// :3021）：存在 → 值；缺席 → **TCL_OK + 空结果**（非错误）。读数走
/// 脚本可见 $env 面（boot 物化遮 RTCL_* 实现旋钮 = is_impl_knob 单源
/// 律；脚本运行期 set ::env(RTCL_*) 写入与 oracle 同形可见）。参数面
/// 同 helper 约定：args = [调用名, "getenv", name]。
fn clock_getenv(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 3 {
        return Err(Error::wrong_args_with_usage(
            args[0].as_str(),
            2,
            args.len(),
            "name",
        ));
    }
    let name = args[2].as_str();
    // $env 阵列元素 = 脚本可见 env 面（boot 物化已遮旋钮；直查阵列而
    // 非 std::env——ClockGetenvObjCmd 的 getenv(3) 在 oracle 读进程
    // 环境，rtcl 的对位面 = $env（env_proc_sync 双向同步进程环境））。
    // 全局面读取（::env——clock.tcl 的 GetSystemTimeZone 在 ::tcl::clock
    // 命名空间内调 getenv；相对名会误落 ns 局部——C 的 getenv(3) 是
    // 进程全局）。
    match interp.get_var(&format!("::env({name})")) {
        Ok(v) => Ok(v.clone()),
        Err(_) => Ok(Value::empty()),
    }
}

fn clock_seconds() -> Result<Value> {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    Ok(Value::from_int(secs as i64))
}

fn clock_clicks(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // `clock clicks ?-milliseconds|-microseconds?`（默认微秒）。
    // tclsh 先查 arity（多词 → wrong # args），再看选项；两选项的
    // 公共前缀（"-"、"-" 短横、"-m"/"-mi"）= ambiguous（oracle 钉形
    // `clock clicks -` 2026-12-09）。
    if args.len() > 3 {
        return Err(usage_err(
            interp,
            "clock clicks ?-switch?".to_string(),
            None,
        ));
    }
    let millis = match args.get(2) {
        None => false,
        Some(a) => {
            let w = a.as_str();
            let hits_ms = "-milliseconds".starts_with(w);
            let hits_us = "-microseconds".starts_with(w);
            if hits_ms && hits_us {
                set_error_code(interp, &ec::lookup_index_option(&w));
                return Err(Error::Msg(format!(
                    "ambiguous option \"{}\": must be -milliseconds or -microseconds",
                    w
                )));
            }
            if hits_ms {
                true
            } else if hits_us {
                false
            } else {
                set_error_code(interp, &ec::lookup_index_option(&w));
                return Err(Error::Msg(format!(
                    "bad option \"{}\": must be -milliseconds or -microseconds",
                    w
                )));
            }
        }
    };
    let dur = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    if millis {
        Ok(Value::from_int(dur.as_millis() as i64))
    } else {
        Ok(Value::from_int(dur.as_micros() as i64))
    }
}

pub(crate) fn clock_microseconds() -> Result<Value> {
    let us = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros();
    Ok(Value::from_int(us as i64))
}

/// X13（tclsh 律）：`clock monotonic` = **系统级** CLOCK_MONOTONIC
///（自启动微秒——oracle 2201951943µs = 系统 uptime；非进程 Instant）。
/// timer 溢出界（12.8/12.9/15.5）的比较钟源同此（12.9 注：内部比较
/// 只到秒级——µs 域基 = 单调钟）。
pub(crate) fn monotonic_us() -> i64 {
    #[cfg(unix)]
    {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
        ts.tv_sec as i64 * 1_000_000 + ts.tv_nsec as i64 / 1_000
    }
    #[cfg(not(unix))]
    {
        0
    }
}

fn clock_milliseconds() -> Result<Value> {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    Ok(Value::from_int(ms as i64))
}

// ── clock format ───────────────────────────────────────────────────────

const FORMAT_USAGE: &str =
    "clock format clockval|now ?-format string? ?-gmt boolean? ?-locale LOCALE? ?-timezone ZONE?";

/// clockval 首参 = now|integer（ClockParseFmtScnArgs 的 "now" 字面）；
/// 非两者 = `bad seconds "<v>": must be now or integer` + CLOCK
/// badOption（oracle 钉形 2026-12-09，clock_ensemble_surface now-* 面）。
fn clockval_arg(interp: &mut Interp, v: &Value) -> Result<i64> {
    // ClockParseFmtScnArgs 的 clockval 面（CLC_OP_FMT）：now 词形；
    // Tcl 整数（hex/bignum 同源解析）——bignum / 越 ±0x00F0000000000000
    // 域 = integer value too large to represent + CLOCK badOption <原形>；
    // 非整数 = bad seconds <原形>: must be now or integer。
    if v.as_str() == "now" {
        return Ok(std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64);
    }
    let bad = |interp: &mut Interp, v: &Value| -> Error {
        super::clock_date::set_ec_elems(interp, &["CLOCK", "badOption", v.as_str()]);
        Error::Msg(format!(
            "bad seconds \"{}\": must be now or integer",
            v.as_str()
        ))
    };
    let ovf = |interp: &mut Interp, v: &Value| -> Error {
        super::clock_date::set_ec_elems(interp, &["CLOCK", "badOption", v.as_str()]);
        Error::Msg("integer value too large to represent".to_string())
    };
    match crate::types::bignum::parse_int(v.as_str()) {
        Some(crate::types::bignum::IntRep::I64(i)) => {
            if i < super::clock_date::TCL_MIN_SECONDS || i > super::clock_date::TCL_MAX_SECONDS {
                return Err(ovf(interp, v));
            }
            Ok(i)
        }
        Some(crate::types::bignum::IntRep::Big(_)) => Err(ovf(interp, v)),
        None => Err(bad(interp, v)),
    }
}

/// `clock format clockval|now ?-format fmt? ?-gmt bool? ?-locale L? ?-timezone Z?`
fn clock_format(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // 奇偶前置检查（ClockFormatObjCmd 的 (objc & 1) == 1 面）。
    if args.len() % 2 == 0 || args.len() < 3 {
        return Err(usage_err(
            interp,
            FORMAT_USAGE.to_string(),
            Some("CLOCK wrongNumArgs"),
        ));
    }

    let seconds = clockval_arg(interp, &args[2])?;

    let mut format_str = "%a %b %d %H:%M:%S %Z %Y".to_string();
    let mut use_gmt = false;
    let mut zone: Option<String> = None;
    let mut locale: Option<String> = None;
    const FMT_OPTS: [&str; 4] = ["-format", "-gmt", "-locale", "-timezone"];
    let mut seen = [false; 4];
    let mut i = 3;

    while i < args.len() {
        let w = args[i].as_str();
        let oi = clock_match_option(
            interp,
            &FMT_OPTS,
            w,
            ": must be -format, -gmt, -locale, or -timezone",
        )?;
        if seen[oi] {
            return Err(clock_bad_opt_dup(interp, w));
        }
        seen[oi] = true;
        if i + 1 >= args.len() {
            return Err(usage_err(
                interp,
                FORMAT_USAGE.to_string(),
                Some("CLOCK wrongNumArgs"),
            ));
        }
        let val = args[i + 1].as_str();
        match FMT_OPTS[oi] {
            "-format" => format_str = val.to_string(),
            "-gmt" => use_gmt = expr_bool(interp, val)?,
            "-locale" => locale = Some(val.to_string()),
            _ => zone = Some(val.to_string()),
        }
        i += 2;
    }

    if use_gmt && zone.is_some() {
        set_error_code(interp, ec::CLOCK_GMTWITHTIMEZONE);
        return Err(Error::Msg(
            "cannot use -gmt and -timezone in same call".to_string(),
        ));
    }
    let (tzr, _tz_key) = tz_resolve(interp, use_gmt, zone.as_deref())?;
    // locale 面（C6）：EnterLocale（目录装载）/mcget（合并字典）/
    // LocalizeFormat（骨架映射——%c/%x/%X/%T/%R/%r/%EY/%D/%+ 展开为
    // locale 模板；三个钩子全在 clock.tcl——oracle C 引擎同链）。
    let (mcd, loc) = locale_mcd(interp, locale.as_deref())?;
    let format_str = match &mcd {
        Some(mcd) => interp
            .eval(&format!(
                "::tcl::clock::LocalizeFormat {} {} {}",
                crate::value::tcl_quote(&loc),
                crate::value::tcl_quote(&format_str),
                crate::value::tcl_quote(&mcd.as_str().to_string()),
            ))?
            .as_str()
            .to_string(),
        None => format_str,
    };
    let ldata = mcd.as_ref().map(LocaleData::from_mcd);
    let out = format_timestamp(seconds, &format_str, &tzr, ldata.as_ref());
    Ok(Value::from_str(&out))
}

/// `-gmt` 的 format 变体：expr 布尔（整数 0/非零，或 Tcl 布尔词）。
fn expr_bool(interp: &mut Interp, text: &str) -> Result<bool> {
    if let Some(n) = Value::from_str(text).as_int() {
        return Ok(n != 0);
    }
    strict_bool(text).ok_or_else(|| {
        // format 走 Tcl 实现的 expr 布尔上下文：错误码是 TCL VALUE
        // NUMBER（与 add/scan 的 Tcl_GetBoolean 路径 ec=NONE 不同）。
        set_error_code(interp, ec::TCL_VALUE_NUMBER);
        Error::Msg(format!("expected boolean value but got \"{}\"", text))
    })
}

// ── clock scan ─────────────────────────────────────────────────────────

const SCAN_USAGE: &str = "clock scan string ?-base seconds? ?-format string? ?-gmt boolean? ?-locale LOCALE? ?-timezone ZONE? ?-validate boolean?";

/// `clock scan string ?-format fmt? ?-gmt bool? ?-base secs? ...`
fn clock_scan(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // 奇偶前置检查（ClockScanObjCmd 的 (objc & 1) == 1 面）。
    if args.len() % 2 == 0 || args.len() < 3 {
        return Err(usage_err(
            interp,
            SCAN_USAGE.to_string(),
            Some("CLOCK wrongNumArgs"),
        ));
    }

    let input = args[2].as_str().to_string();
    let mut use_gmt = false;
    let mut zone: Option<String> = None;
    let mut format: Option<String> = None;
    let mut base: Option<i64> = None;
    let mut locale: Option<String> = None;
    let mut validate_opt: Option<bool> = None;
    const SCAN_OPTS: [&str; 6] = [
        "-base",
        "-format",
        "-gmt",
        "-locale",
        "-timezone",
        "-validate",
    ];
    let mut seen = [false; 6];
    let mut i = 3;
    while i < args.len() {
        let w = args[i].as_str();
        let oi = clock_match_option(
            interp,
            &SCAN_OPTS,
            w,
            ": must be -base, -format, -gmt, -locale, -timezone or -validate",
        )?;
        if seen[oi] {
            return Err(clock_bad_opt_dup(interp, w));
        }
        seen[oi] = true;
        if i + 1 >= args.len() {
            return Err(usage_err(
                interp,
                SCAN_USAGE.to_string(),
                Some("CLOCK wrongNumArgs"),
            ));
        }
        let val = args[i + 1].as_str();
        match SCAN_OPTS[oi] {
            "-gmt" => {
                use_gmt = strict_bool(val).ok_or_else(|| {
                    Error::Msg(format!("expected boolean value but got \"{}\"", val))
                })?;
            }
            "-timezone" => zone = Some(val.to_string()),
            "-format" => format = Some(val.to_string()),
            "-locale" => locale = Some(val.to_string()),
            // 9.1 CLC_OP_SCN 的 -validate（per-call 覆写全局
            // defFlags——oracle sc-validate-* 钉形 2026-12-09）。
            "-validate" => {
                validate_opt = Some(strict_bool(val).ok_or_else(|| {
                    Error::Msg(format!("expected boolean value but got \"{}\"", val))
                })?);
            }
            "-base" => {
                // ClockParseFmtScnArgs 的 base 面（tclClock.c:3474-3498）：
                // "now"/"-now" 词形 + 坏词 = bad seconds 形 + ec；
                // bignum/越域 = integer value too large to represent。
                let b = val.as_bytes();
                let now_word = (b.len() == 3 && b[0] == b'n') || (b.len() == 4 && b[1] == b'n');
                if !now_word {
                    match crate::types::bignum::parse_int(val) {
                        Some(crate::types::bignum::IntRep::I64(bv)) => {
                            if bv < super::clock_date::TCL_MIN_SECONDS
                                || bv > super::clock_date::TCL_MAX_SECONDS
                            {
                                set_ec_elems(interp, &["CLOCK", "badOption", val]);
                                return Err(Error::Msg(
                                    "integer value too large to represent".to_string(),
                                ));
                            }
                            base = Some(bv);
                        }
                        Some(crate::types::bignum::IntRep::Big(_)) => {
                            set_ec_elems(interp, &["CLOCK", "badOption", val]);
                            return Err(Error::Msg(
                                "integer value too large to represent".to_string(),
                            ));
                        }
                        None => {
                            if val != "now" && val != "-now" {
                                set_ec_elems(interp, &["CLOCK", "badOption", val]);
                                return Err(Error::Msg(format!(
                                    "bad seconds \"{}\": must be now or integer",
                                    val
                                )));
                            }
                            // baseNow：base 留 None（后取 now 秒）。
                        }
                    }
                }
            }
            _ => {}
        }
        i += 2;
    }
    if use_gmt && zone.is_some() {
        set_error_code(interp, ec::CLOCK_GMTWITHTIMEZONE);
        return Err(Error::Msg(
            "cannot use -gmt and -timezone in same call".to_string(),
        ));
    }

    // tz 面（ClockParseFmtScnArgs 后解析——SetupTimeZone/GetSystemTimeZone
    // 钩子；坏名 = clock.tcl 原生错形）。
    // 空 -timezone 值 = 系统时区（ClockParseFmtScnArgs 的
    // timezoneObj->length == 0 面）。
    let zone_eff = zone.as_deref().filter(|z| !z.is_empty());
    let (tzr, tz_key) = tz_resolve(interp, use_gmt, zone_eff)?;
    let (mcd, loc) = locale_mcd(interp, locale.as_deref())?;
    let ldata = mcd.as_ref().map(LocaleData::from_mcd);

    // 显式 -format：按格式解析（tclsh 的 strptime 面）；自由格式（无
    // -format）不收 -locale（ClockScanObjCmd 的 legacy 面）。
    if let Some(fmt) = format {
        let base_epoch = base.unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0)
        });
        let opts = super::clock_date::ScanOpts {
            base_val: base_epoch,
            validate: validate_opt.unwrap_or(interp.clock_cfg.validate),
            flags: if validate_opt.unwrap_or(interp.clock_cfg.validate) {
                super::clock_date::CLF_VALIDATE
            } else {
                0
            },
        };
        // ClockLocalizeFormat（TclClockScan 首步——%x/%D/%c/%T 等
        // 骨架按 locale 展开为消息模板——oracle 同链）。
        let fmt = if let Some(mcd) = &mcd {
            interp
                .eval(&format!(
                    "::tcl::clock::LocalizeFormat {} {} {}",
                    crate::value::tcl_quote(&loc),
                    crate::value::tcl_quote(&fmt),
                    crate::value::tcl_quote(&mcd.as_str().to_string()),
                ))?
                .as_str()
                .to_string()
        } else {
            fmt
        };
        let gmt_lit = use_gmt;
        let cfg = interp.clock_cfg.clone();
        let mut tz_state = std::mem::take(&mut interp.clock_cfg.tz_state);
        let r = super::clock_date::engine_fmt_scan(
            interp,
            &input,
            &fmt,
            &opts,
            &tzr,
            &tz_key,
            gmt_lit,
            ldata.as_ref(),
            &cfg,
            &mut tz_state,
        );
        interp.clock_cfg.tz_state = tz_state;
        return match r {
            Ok(epoch) => Ok(Value::from_int(epoch)),
            Err(super::clock_date::ScanEngineFail::Propagate(e)) => Err(e),
            Err(super::clock_date::ScanEngineFail::TooLarge) => {
                set_ec_elems(interp, &["CLOCK", "dateTooLarge"]);
                Err(Error::Msg(
                    "integer value too large to represent".to_string(),
                ))
            }
            Err(super::clock_date::ScanEngineFail::FreeParse) => unreachable!(),
            Err(super::clock_date::ScanEngineFail::Mismatch) => {
                set_ec_elems(interp, &["CLOCK", "badInputString"]);
                Err(Error::Msg(
                    "input string does not match supplied format".to_string(),
                ))
            }
        };
    }
    if locale.is_some() {
        set_error_code(interp, ec::CLOCK_FLAGWITHLEGACYFORMAT);
        return Err(Error::Msg(
            "legacy [clock scan] does not support -locale".to_string(),
        ));
    }

    // 自由格式（tclGetDate.y/tclDate.c 文法整 port——clock_date.rs）。
    let base_epoch = base.unwrap_or_else(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    });
    let opts = super::clock_date::ScanOpts {
        base_val: base_epoch,
        validate: validate_opt.unwrap_or(interp.clock_cfg.validate),
        flags: if validate_opt.unwrap_or(interp.clock_cfg.validate) {
            super::clock_date::CLF_VALIDATE
        } else {
            0
        },
    };
    let cfg = interp.clock_cfg.clone();
    let mut tz_state = std::mem::take(&mut interp.clock_cfg.tz_state);
    let r = super::clock_date::engine_free_scan(
        interp,
        &input,
        &opts,
        &tzr,
        &tz_key,
        use_gmt,
        &cfg,
        &mut tz_state,
    );
    interp.clock_cfg.tz_state = tz_state;
    match r {
        Ok(epoch) => Ok(Value::from_int(epoch)),
        Err(super::clock_date::ScanEngineFail::Propagate(e)) => Err(e),
        Err(super::clock_date::ScanEngineFail::TooLarge) => {
            set_ec_elems(interp, &["CLOCK", "dateTooLarge"]);
            Err(Error::Msg(
                "integer value too large to represent".to_string(),
            ))
        }
        Err(super::clock_date::ScanEngineFail::Mismatch) => {
            set_ec_elems(interp, &["CLOCK", "badInputString"]);
            Err(Error::Msg(
                "input string does not match supplied format".to_string(),
            ))
        }
        Err(super::clock_date::ScanEngineFail::FreeParse) => unreachable!(),
    }
}

/// 按 `-format` 解析（strptime 面的 Tcl 语义，2026-11-06 实测）：
/// * 数字字段跳过前导空白、1-2 位（%Y 恰 4 位、%j 1-3 位）；
/// * 格式里的空白要求输入至少一个空白并吞掉整段（格式化串尾随空格
///   须有对应输入空白）；
/// * 格式中缺席的日期字段从 `-base` 取，缺席的时间字段默认 0；
/// * %y 窗口：00-37→20xx、38-99→19xx（Tcl 的 32 位 time_t 安全窗）；
/// * %B/%b 收全称与缩写、大小写不敏感；%a/%A 解析但忽略（不做一致性
///   校验）；%p 参与 12 小时换算；%z 支持 +HHMM/+HH:MM 并回推；
///   %Z 消费字母并忽略；%s 直接取 epoch；%% 字面。
/// * 日期归一化交给 mktime / days_from_civil（Feb 30 → Mar 1、13 月
///   → 次年 1 月，tclsh 同）。
/// `scan_with_format` 的失败种类（None 返回时的原因）。
enum ScanFail {
    Mismatch,
    BadZone(String),
    /// SetupTimeZone 钩子错误直传（clock.tcl 原生错形——`time zone
    /// ":X" not found` 面）。
    Propagate(Error),
    /// %s 越出 i64 域（integer value too large + CLOCK dateTooLarge）。
    TooLarge,
}

/// clock scan -format 的解析字段（ARCH-TODO E3 校验面）。`*_given` =
/// 字段在格式/输入中出现（C 的 CLF_* 旗标对位——校验只看在席字段）；
/// year/month/day/hour/minute/second = 合成值（缺席字段从 -base 取，
/// 与 C 的 yyYear 从基准时刻播种同形）。
pub(crate) struct ScanFields {
    y_given: bool,
    mo_given: bool,
    d_given: bool,
    yd_given: bool,
    time_given: bool,
    /// %a/%A 星期（ISO 1..7）——月日组装的一致性校验面。
    a_dow: Option<i64>,
    yd: i64,
    year: i64,
    month: i64,
    day: i64,
    h_raw: i64,
    pm: Option<bool>,
    minute: i64,
    second: i64,
}

impl ScanFields {
    /// %s 短路形（无历法字段——校验空转，C 的 CLF_* 全_unset 同形）。
    fn none() -> Self {
        ScanFields {
            y_given: false,
            mo_given: false,
            d_given: false,
            yd_given: false,
            time_given: false,
            a_dow: None,
            yd: 1,
            year: 1970,
            month: 1,
            day: 1,
            h_raw: 0,
            pm: None,
            minute: 0,
            second: 0,
        }
    }
}

fn scan_with_format(
    interp: &mut Interp,
    input: &str,
    fmt: &str,
    base: i64,
    tzr: &TzRes,
    ldata: Option<&LocaleData>,
    fail: &mut ScanFail,
) -> Option<(i64, ScanFields)> {
    #[derive(Default)]
    struct F {
        y: Option<i64>,
        y2: Option<i64>,
        mo: Option<i64>,
        d: Option<i64>,
        yd: Option<i64>,
        h: Option<i64>,
        mi: Option<i64>,
        se: Option<i64>,
        pm: Option<bool>,
        epoch: Option<i64>,
        tz: Option<i64>,
        zone_name: Option<String>,
        /// 小写化后的查找键（zone_abbrev 用——原形另存 zone_name）。
        zone_lookup: Option<String>,
        /// ISO 周三件套（%G 年 / %V 周 / %u 日 1..7——CLF_ISO8601WEEK
        /// 面，组装走 GetJulianDayFromEraYearWeekDay 对应物）。
        gy: Option<i64>,
        wk: Option<i64>,
        u_dow: Option<i64>,
        /// %a/%A 星期名（ISO 1..7——CLF_DAYOFWEEK：ISO 组装参与、月日
        /// 组装做一致性校验；9.1 起 %a 非“解析即忽略”）。
        a_dow: Option<i64>,
        /// %C 世纪（%C%y 组合 → year = C*100 + yoc——clock-8 面）。
        century: Option<i64>,
        /// %J 儒略日号（%s/%J 对日期字段取优先——clock-9/13 面）。
        jday: Option<i64>,
    }
    let chars: Vec<char> = input.chars().collect();
    let mut pos = 0usize;
    let mut f = F::default();
    // tclsh：输入两端的多余空白忽略（格式内空白仍须有输入空白对应）。
    while pos < chars.len() && chars[pos].is_whitespace() {
        pos += 1;
    }
    let fmt_chars: Vec<char> = fmt.chars().collect();
    let mut fi = 0usize;

    let skip_ws = |pos: &mut usize| {
        while *pos < chars.len() && chars[*pos].is_whitespace() {
            *pos += 1;
        }
    };
    let digits = |pos: &mut usize, min: usize, max: usize| -> Option<i64> {
        let start = *pos;
        while *pos < chars.len() && *pos - start < max && chars[*pos].is_ascii_digit() {
            *pos += 1;
        }
        if *pos - start < min {
            return None;
        }
        chars[start..*pos]
            .iter()
            .collect::<String>()
            .parse::<i64>()
            .ok()
    };
    let word = |pos: &mut usize| -> Option<String> {
        let start = *pos;
        while *pos < chars.len() && chars[*pos].is_ascii_alphabetic() {
            *pos += 1;
        }
        if *pos == start {
            return None;
        }
        Some(
            chars[start..*pos]
                .iter()
                .collect::<String>()
                .to_ascii_lowercase(),
        )
    };

    while fi < fmt_chars.len() {
        let c = fmt_chars[fi];
        fi += 1;
        if c == '%' {
            if fi >= fmt_chars.len() {
                return None;
            }
            let spec = fmt_chars[fi];
            fi += 1;
            match spec {
                'Y' => {
                    skip_ws(&mut pos);
                    f.y = Some(digits(&mut pos, 4, 4)?);
                }
                'y' => {
                    skip_ws(&mut pos);
                    f.y2 = Some(digits(&mut pos, 1, 2)?);
                }
                'm' => {
                    skip_ws(&mut pos);
                    f.mo = Some(digits(&mut pos, 1, 2)?);
                }
                'd' | 'e' => {
                    skip_ws(&mut pos);
                    f.d = Some(digits(&mut pos, 1, 2)?);
                }
                'H' => {
                    skip_ws(&mut pos);
                    f.h = Some(digits(&mut pos, 1, 2)?);
                }
                'I' => {
                    skip_ws(&mut pos);
                    f.h = Some(digits(&mut pos, 1, 2)?);
                }
                'M' => {
                    skip_ws(&mut pos);
                    f.mi = Some(digits(&mut pos, 1, 2)?);
                }
                'S' => {
                    skip_ws(&mut pos);
                    f.se = Some(digits(&mut pos, 1, 2)?);
                }
                'j' => {
                    skip_ws(&mut pos);
                    f.yd = Some(digits(&mut pos, 1, 3)?);
                }
                'G' => {
                    skip_ws(&mut pos);
                    f.gy = Some(digits(&mut pos, 4, 4)?);
                }
                // %g = ISO 年两位（世纪窗——clock-17.1 钉形 70→1970）。
                'g' => {
                    skip_ws(&mut pos);
                    f.gy = Some(map_two_digit_year(digits(&mut pos, 1, 2)?));
                }
                'V' => {
                    skip_ws(&mut pos);
                    f.wk = Some(digits(&mut pos, 1, 2)?);
                }
                'u' => {
                    skip_ws(&mut pos);
                    f.u_dow = Some(digits(&mut pos, 1, 1)?);
                }
                // %w = 周日基星期位（0=Sun → ISO 7——clock-12.4 钉形）。
                'w' => {
                    skip_ws(&mut pos);
                    let w0 = digits(&mut pos, 1, 1)?;
                    f.u_dow = Some(if w0 == 0 { 7 } else { w0 });
                }
                // %N = 空格补宽月（扫描面：吃空白后 1-2 位——clock-8.21
                // 钉形）。
                'N' => {
                    skip_ws(&mut pos);
                    f.mo = Some(digits(&mut pos, 1, 2)?);
                }
                'C' => {
                    skip_ws(&mut pos);
                    f.century = Some(digits(&mut pos, 1, 2)?);
                }
                'J' => {
                    skip_ws(&mut pos);
                    f.jday = Some(digits(&mut pos, 7, 10)?);
                }
                'O' => {
                    if fi >= fmt_chars.len() {
                        return None;
                    }
                    let ospec = fmt_chars[fi];
                    fi += 1;
                    // %O 数值 = 数字或 LOCALE_NUMERALS 词（逆查——罗马
                    // "ii" → 2，clock-8.2 钉形）。
                    macro_rules! ov {
                        () => {{
                            // 词形（罗马数字含 "?"——00 的词）= 非空格
                            // 非数字非冒号段：先表内最长前缀逆查，未中
                            // 退数字（clock-29.3 "?"→00 钉形）。
                            // %O = LocaleListMatcher（ScnOTokenMap）：
                            // 表内词条最长前缀匹配（大小写不敏感——
                            // roman "ii"/"?"，clock-8.22/29.3 钉形）；
                            // 表外（如 plain 数字）退数字解析。oracle 的
                            // msgcat idx-tree 缓存序面（同 locale 首建
                            // 后 mcmset 不重建）另案记录——套件序与隔
                            // 离探针行为差由此而来（2026-12-10）。
                            if pos < chars.len()
                                && !chars[pos].is_ascii_digit()
                                && chars[pos] != ':'
                            {
                                let mut best: Option<(usize, i64)> = None;
                                if let Some(ns) = ldata.and_then(|l| l.numerals.as_ref()) {
                                    for (idx, w) in ns.iter().enumerate() {
                                        if w.is_empty() {
                                            continue;
                                        }
                                        if pos + w.len() <= chars.len()
                                            && chars[pos..pos + w.len()]
                                                .iter()
                                                .collect::<String>()
                                                .eq_ignore_ascii_case(w)
                                            && best.map(|(bl, _)| w.len() > bl).unwrap_or(true)
                                        {
                                            best = Some((w.len(), idx as i64));
                                        }
                                    }
                                }
                                match best {
                                    Some((len, v)) => {
                                        pos += len;
                                        Some(v)
                                    }
                                    None => None,
                                }
                            } else {
                                digits(&mut pos, 1, 2)
                            }
                        }};
                    }
                    match ospec {
                        'd' | 'e' => {
                            skip_ws(&mut pos);
                            f.d = Some(ov!()?);
                        }
                        'm' => {
                            skip_ws(&mut pos);
                            f.mo = Some(ov!()?);
                        }
                        'y' => {
                            skip_ws(&mut pos);
                            f.y2 = Some(ov!()?);
                        }
                        'H' | 'I' | 'k' | 'l' => {
                            // %Ol = 12 时（roman "xii" → 12——clock-29.1000
                            // 钉形）；meridian 组合由 %p 臂承担。
                            skip_ws(&mut pos);
                            f.h = Some(ov!()?);
                        }
                        'M' => {
                            skip_ws(&mut pos);
                            f.mi = Some(ov!()?);
                        }
                        'S' => {
                            skip_ws(&mut pos);
                            f.se = Some(ov!()?);
                        }
                        _ => return None,
                    }
                }
                'p' => {
                    skip_ws(&mut pos);
                    let w = word(&mut pos)?;
                    f.pm = Some(match w.as_str() {
                        "am" => false,
                        "pm" => true,
                        _ => return None,
                    });
                }
                'b' | 'h' | 'B' => {
                    skip_ws(&mut pos);
                    let w = word(&mut pos)?;
                    f.mo = Some(match_month_name(&w)?);
                }
                'a' | 'A' => {
                    skip_ws(&mut pos);
                    let w = word(&mut pos)?;
                    // LocaleListMatcher 面（DAYS_OF_WEEK_ABBREV 表——
                    // 精确匹配大小写不敏感；"Ma" 前缀不收——clock-6.12
                    // 钉形）；缺表退英文根表同法。
                    let idx = ldata
                        .and_then(|l| l.days_abbrev.as_ref())
                        .and_then(|l| l.iter().position(|n| n.eq_ignore_ascii_case(&w)))
                        .or_else(|| {
                            ldata
                                .and_then(|l| l.days_full.as_ref())
                                .and_then(|l| l.iter().position(|n| n.eq_ignore_ascii_case(&w)))
                        })
                        .or_else(|| {
                            WEEKDAY_NAMES
                                .iter()
                                .position(|n| n.eq_ignore_ascii_case(&w))
                        })?;
                    // 表序 0=Sunday → ISO 1..7（Mon=1..Sun=7）。
                    f.a_dow = Some(if idx == 0 { 7 } else { idx as i64 });
                }
                's' => {
                    skip_ws(&mut pos);
                    let neg = pos < chars.len() && chars[pos] == '-';
                    if neg {
                        pos += 1;
                    }
                    let st = pos;
                    while pos < chars.len() && chars[pos].is_ascii_digit() {
                        pos += 1;
                    }
                    if pos == st {
                        return None;
                    }
                    let txt = chars[st..pos].iter().collect::<String>();
                    // 全域解析（clock-6.0/6.1 i64 极值；越 i64 域 =
                    // `integer value too large to represent` + CLOCK
                    // dateTooLarge——clock-6.9/6.10 钉形）。
                    match txt.parse::<i128>() {
                        Ok(v) => {
                            let sv = if neg { -v } else { v };
                            if sv < i64::MIN as i128 || sv > i64::MAX as i128 {
                                *fail = ScanFail::TooLarge;
                                return None;
                            }
                            f.epoch = Some(sv as i64);
                        }
                        Err(_) => {
                            *fail = ScanFail::TooLarge;
                            return None;
                        }
                    }
                }
                'z' => {
                    skip_ws(&mut pos);
                    let sign = match chars.get(pos) {
                        Some('+') => 1i64,
                        Some('-') => -1,
                        _ => return None,
                    };
                    pos += 1;
                    let hh = digits(&mut pos, 2, 2)?;
                    if chars.get(pos) == Some(&':') {
                        pos += 1;
                    }
                    let mm = digits(&mut pos, 2, 2)?;
                    f.tz = Some(sign * (hh * 3600 + mm * 60));
                }
                'Z' => {
                    skip_ws(&mut pos);
                    let start = pos;
                    let mut w = word(&mut pos)?;
                    // tclsh 的 %Z token 收字母后**可选一串数字**（zp4/
                    // zp5/zp6；"est5edt" 仍 mismatch——数字后还有字母）。
                    let dstart = pos;
                    while pos < chars.len() && chars[pos].is_ascii_digit() {
                        pos += 1;
                    }
                    if pos > dstart {
                        w.push_str(&chars[dstart..pos].iter().collect::<String>());
                    }
                    // 未知缩写的错误面 = `time zone ":<原形>" not found`
                    // + CLOCK badTimeZone :<原形>（oracle Z-upper-miss 钉
                    // 形——大小写按输入原样；ClockScanCommit 的 TZData
                    // 查找缺表路径）。缩写命中不分大小写（zone_abbrev）。
                    f.zone_name = Some(chars[start..pos].iter().collect::<String>());
                    f.zone_lookup = Some(w);
                }
                '%' => {
                    if chars.get(pos) != Some(&'%') {
                        return None;
                    }
                    pos += 1;
                }
                'n' => {
                    if chars.get(pos) != Some(&'\n') {
                        return None;
                    }
                    pos += 1;
                }
                't' => {
                    if chars.get(pos) != Some(&'\t') {
                        return None;
                    }
                    pos += 1;
                }
                _ => return None,
            }
        } else if c.is_whitespace() {
            // 格式空白：输入须有至少一个空白，吞掉整段。
            if pos >= chars.len() || !chars[pos].is_whitespace() {
                return None;
            }
            skip_ws(&mut pos);
        } else {
            if chars.get(pos) != Some(&c) {
                return None;
            }
            pos += 1;
        }
    }
    // 尾随空白忽略；其余尾随文本 → mismatch（tclsh 同）。
    while pos < chars.len() && chars[pos].is_whitespace() {
        pos += 1;
    }
    if pos != chars.len() {
        return None;
    }
    if let Some(e) = f.epoch {
        return Some((e, ScanFields::none()));
    }
    if let Some(jd) = f.jday {
        // %J 面：儒略日定日期，时刻字段照常叠加（oracle 钉形：
        // %J %H:%M:%S + "00:00:59" → 59、+ "12 AM"（=0 时）→ 0——
        // 加法模型 2026-12-10 双向验证）。
        let (a, b, c) = civil_from_jdn(jd);
        let _ = (a, b, c);
        let epoch = (jd - JDN_POSIX_EPOCH) * 86400
            + f.h.unwrap_or(0) * 3600
            + f.mi.unwrap_or(0) * 60
            + f.se.unwrap_or(0);
        return Some((epoch, ScanFields::none()));
    }

    // -base 的历法分解（年/月/日兜底）+ 组合（%Z 臂以 UTC 上下文取
    // base 历法——TzRes::Utc；其余按 tz 面）。
    let fields_of = |tz_eff: &TzRes| -> Option<(i64, i64, i64, i64, i64, i64)> {
        let Some((by, bmo, bd, _, _, _)) = clock_civil(base, tz_eff) else {
            return None;
        };
        let has_y = if let Some(c) = f.century {
            // %C%y 组合（clock-8 面）：year = C*100 + yoc。
            Some(c * 100 + f.y2.unwrap_or(0))
        } else {
            f.y.or_else(|| f.y2.map(map_two_digit_year))
        };

        // 9.1 字段合成规则（oracle 2026-12-09 compo 探针钉形；base =
        // 2000-02-29 闰日钉形）——**在席字段替换、缺席字段取 base、组合后
        // 归一化**（%Y 单给 + base 2/29 → 1999-03-01：非法组合由 JDN 数学
        // 归一化，非复位 1/1）：
        // * %Y/%y 单给 → 年生效（月/日取 base，2/29→3/1 归一化）；
        // * %m/%B 单给 → 月生效（日取 base）；
        // * %d/%e 单给 → 日生效（月/年取 base）；
        // * %j + 年 → 年 1 月 1 日起算 day-of-year；%j 单给 → 年取 base；
        // * 时间字段只有 %H/%I 出现才整体生效（单给 %M/%S 忽略）。
        let (yy, mo, dd) = if f.gy.is_some() || f.wk.is_some() || f.u_dow.is_some() {
            // ISO 周面（CLF_ISO8601WEEK——ClockAssembleJulianDay 的
            // GetJulianDayFromEraYearWeekDay 臂；缺席字段取 base 的 ISO
            // 分解同形）。
            let (biy, bwk, bdw) = {
                let mut bf = ClockDateFields {
                    julian_day: jdn_from_civil(by, bmo, bd),
                    ..Default::default()
                };
                clock_year_week_day(&mut bf, GREGORIAN_CHANGE_JDN);
                (bf.iso8601_year, bf.iso8601_week, bf.day_of_week)
            };
            let iy = f.gy.unwrap_or(has_y.unwrap_or(biy));
            let wk = f.wk.unwrap_or(bwk);
            let dow = f.u_dow.or(f.a_dow).unwrap_or(bdw);
            let mut wf = ClockDateFields {
                bce: false,
                iso8601_year: iy,
                iso8601_week: wk,
                day_of_week: dow,
                ..Default::default()
            };
            clock_jd_from_weekday(&mut wf, GREGORIAN_CHANGE_JDN);
            civil_from_jdn(wf.julian_day)
        } else if let (Some(y), Some(yd)) = (has_y, f.yd) {
            let (a, b, c) = civil_from_jdn(jdn_from_civil(y, 1, 1) + yd - 1);
            (a, b, c)
        } else if let Some(yd) = f.yd {
            let (a, b, c) = civil_from_jdn(jdn_from_civil(by, 1, 1) + yd - 1);
            let _ = a;
            (by, b, c)
        } else {
            let y = has_y.unwrap_or(by);
            let mo = f.mo.unwrap_or(bmo);
            let dd = f.d.unwrap_or(bd);
            (y, mo, dd)
        };

        let (mut hour, mut minute, mut second) = (0i64, 0i64, 0i64);
        if f.h.is_some() {
            hour = f.h.unwrap();
            if let Some(pm) = f.pm {
                // 12 小时制换算（%I 后接 %p）：12 AM → 0，12 PM → 12。
                let h12 = hour % 12;
                hour = if pm { h12 + 12 } else { h12 };
            }
            minute = f.mi.unwrap_or(0);
            second = f.se.unwrap_or(0);
        }

        Some((yy, mo, dd, hour, minute, second))
    };
    let compute = |tz_eff: &TzRes| -> Option<i64> {
        let (yy, mo, dd, hour, minute, second) = fields_of(tz_eff)?;
        Some(if let Some(off) = f.tz {
            // %z：字段按 UTC 解释后减去偏移。
            epoch_from_jdn(jdn_from_civil(yy, mo, dd), hour, minute, second) - off
        } else {
            clock_epoch(yy, mo, dd, hour, minute, second, tz_eff)
        })
    };

    // %Z：时区缩写表（tclDate.c TimezoneTable——名字不分大小写）；
    // %Z 优先于 -gmt 与 -timezone；未知缩写 = `time zone ":<原形>" not
    // found` + CLOCK badTimeZone（ClockScanCommit 的 TZData 查找缺表
    // 面；tzdata 装载面见 miss 臂）。
    let mut prop_err: Option<Error> = None;
    let epoch = if let Some(name) = &f.zone_name {
        match f.zone_lookup.as_deref().and_then(zone_abbrev) {
            Some(off) => {
                let (yy, mo, dd, hour, minute, second) = fields_of(&TzRes::Utc)?;
                epoch_from_jdn(jdn_from_civil(yy, mo, dd), hour, minute, second) + off
            }
            None => {
                // ClockScanCommit 的 tzName → TZData 链：SetupTimeZone
                // 钩子装载（成功 → 表；失败 → clock.tcl 原生错形直传——
                // `time zone ":X" not found`，oracle Z-upper-miss 钉形）。
                match interp.eval(&format!(
                    "::tcl::clock::SetupTimeZone {}",
                    crate::value::tcl_quote(name)
                )) {
                    Err(e) => {
                        prop_err = Some(e);
                        0
                    }
                    Ok(_) => {
                        let rows = tz_table(interp, name);
                        let off = clock_lookup_last_transition(&rows, base)
                            .map(|idx| rows[idx].1)
                            .unwrap_or(0);
                        let (yy, mo, dd, hour, minute, second) = fields_of(&TzRes::Utc)?;
                        epoch_from_jdn(jdn_from_civil(yy, mo, dd), hour, minute, second) + off
                    }
                }
            }
        }
    } else {
        compute(tzr)?
    };
    if let Some(e) = prop_err {
        *fail = ScanFail::Propagate(e);
        return None;
    }
    // 校验面字段（ARCH-TODO E3）：合成值按 tz 面分解（%Z 分支的本地年
    // 界差仅影响基准年缺席时的 leap 判定——年界 midnight 边缘，KNOWN-
    // STUBS 记录）。
    let (year, month, day, _hour_composed, minute, second) = fields_of(tzr)?;
    let sf = ScanFields {
        y_given: f.y.is_some() || f.y2.is_some(),
        mo_given: f.mo.is_some(),
        d_given: f.d.is_some(),
        yd_given: f.yd.is_some(),
        time_given: f.h.is_some(),
        a_dow: f.a_dow,
        yd: f.yd.unwrap_or(1),
        year,
        month,
        day,
        h_raw: f.h.unwrap_or(0),
        pm: f.pm,
        minute,
        second,
    };
    Some((epoch, sf))
}

/// ClockValidDate 的 stage-1 移植（tclClock.c:3853-4002，ARCH-TODO E3
/// 守卫）：clock scan -format 解析后的日期/时刻校验——oracle 初始即
/// 开（defFlags = CLF_VALIDATE），`configure -validate 0` 全关。错误形
/// = `unable to convert input string: <msg>` + `CLOCK invInpStr <code>`
///（oracle 实测 2026-12-05：invalid day/month/year/day of year/time
/// (hour)/time (minutes)/time 七形）。
/// 未移植（KNOWN-STUBS）：ambiguous year/ambiguous day（iso8601 年与
/// mmdd-vs-ddd 双路径对照）、day-of-week 一致性（%a rtcl 解析即忽略）、
/// stage-2 的时区空洞（out-of-time）与 maxJDN 上限；自由格式 scan 的
/// 校验（ClockFreeScan 面）同样未接。
fn validate_scan_fields(
    interp: &mut Interp,
    f: &ScanFields,
    validate_opt: Option<bool>,
) -> Result<()> {
    // -validate 旗标 per-call 覆写全局 defFlags（9.1 CLF_VALIDATE 面）。
    if !validate_opt.unwrap_or(interp.clock_cfg.validate) {
        return Ok(());
    }
    let fail = |interp: &mut Interp, msg: &str, code: &str| -> Result<()> {
        set_error_code(interp, &ec::clock_invinpstr(&code));
        Err(Error::Msg(format!("unable to convert input string: {msg}")))
    };
    let leap = |y: i64| y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let (min_year, max_year) = (interp.clock_cfg.min_year, interp.clock_cfg.max_year);
    if f.y_given && (f.year < min_year || f.year > max_year) {
        return fail(interp, "invalid year", "year");
    }
    if f.mo_given && (f.month < 1 || f.month > 12) {
        return fail(interp, "invalid month", "month");
    }
    if f.d_given {
        if f.day < 1 {
            return fail(interp, "invalid day", "day");
        }
        if f.mo_given {
            let mlen = [
                31i64,
                if leap(f.year) { 29 } else { 28 },
                31,
                30,
                31,
                30,
                31,
                31,
                30,
                31,
                30,
                31,
            ];
            if f.day > mlen[(f.month - 1).max(0) as usize % 12] {
                return fail(interp, "invalid day", "day");
            }
        }
    }
    if f.yd_given {
        let dim = if leap(f.year) { 366 } else { 365 };
        if f.yd < 1 || f.yd > dim {
            return fail(interp, "invalid day of year", "day of year");
        }
    }
    if f.yd_given && f.d_given {
        // %j 与 %d 双路径（mmdd-vs-ddd 对照）→ ambiguous day（clock-11
        // 面钉形；ClockValidDate 的 ambiguous-day 检查）。
        return fail(interp, "ambiguous day", "{ambiguous day}");
    }
    if let Some(a_dow) = f.a_dow {
        // CLF_DAYOFWEEK + date → 星期一致性（invalid day of week
        // ——oracle date-wd 钉形；ISO 1..7，(JDN+1) mod 7 同面）。
        if f.mo_given || f.d_given || f.y_given {
            let got = ((jdn_from_civil(f.year, f.month, f.day) + 1).rem_euclid(7)) as i64;
            let got = if got == 0 { 7 } else { got };
            if got != a_dow {
                return fail(interp, "invalid day of week", "{day of week}");
            }
        }
    }
    if f.time_given {
        let limit = if f.pm.is_some() { 12 } else { 23 };
        if f.h_raw > limit {
            if f.pm.is_none() && f.h_raw == 24 {
                // 24:00 特形 = 次日 00:00（tclClock.c:3977 aee9f2b916）。
                if f.minute != 0 || f.second != 0 {
                    return fail(interp, "invalid time", "time");
                }
            } else {
                return fail(interp, "invalid time (hour)", "hour");
            }
        }
        if f.minute < 0 || f.minute > 59 {
            return fail(interp, "invalid time (minutes)", "minutes");
        }
        if f.second < 0 || f.second > 59 {
            return fail(interp, "invalid time", "seconds");
        }
    }
    Ok(())
}

/// 时区缩写 → 偏移（epoch = 该墙钟按 UTC 解释 + off；off = -本地东向偏移）。
/// 表按 tclsh 8.6.17 逐个实测（与 tclDate.c 的 TimezoneTable 同源，
/// 但本机 oracle 的个别条目与 vendored 新版不同，以 oracle 为准）。
fn zone_abbrev(lower: &str) -> Option<i64> {
    let h = 3600i64;
    Some(match lower {
        "gmt" | "ut" | "utc" | "wet" => 0,
        "bst" => -h,
        "wat" => h,
        "at" => 2 * h,
        "nft" | "nst" => 7 * h / 2,
        "ndt" => 5 * h / 2,
        "ast" => 4 * h,
        "adt" => 3 * h,
        "est" => 5 * h,
        "edt" => 4 * h,
        "cst" => 6 * h,
        "cdt" => 5 * h,
        "mst" => 7 * h,
        "mdt" => 6 * h,
        "pst" => 8 * h,
        "pdt" => 7 * h,
        "yst" => 9 * h,
        "ydt" => 8 * h,
        "akst" => 9 * h,
        "akdt" => 8 * h,
        "hst" => 10 * h,
        "hdt" => 9 * h,
        "cat" | "ahst" => 10 * h,
        "nt" => 11 * h,
        "idlw" => 12 * h,
        "cet" | "met" | "mewt" | "swt" | "fwt" => -h,
        "cest" | "mest" | "sst" | "fst" | "eet" => -2 * h,
        "bt" => -3 * h,
        "it" => -7 * h / 2,
        "zp4" => -4 * h,
        "zp5" => -5 * h,
        "ist" => -11 * h / 2,
        "zp6" => -6 * h,
        "wast" => -7 * h,
        "wadt" => -8 * h,
        "jt" => -15 * h / 2,
        "cct" => -8 * h,
        "jst" | "kst" => -9 * h,
        "jdt" | "kdt" => -10 * h,
        "cast" => -19 * h / 2,
        "cadt" => -21 * h / 2,
        "east" | "gst" => -10 * h,
        "eadt" => -21 * h / 2,
        "nzt" | "nzst" | "idle" => -12 * h,
        "nzdt" => -13 * h,
        _ => return None,
    })
}

/// %y → 世纪：Tcl 的 32 位 time_t 安全窗（00-37 → 2000+，38-99 → 1900+）。
fn map_two_digit_year(y: i64) -> i64 {
    if y <= 37 {
        2000 + y
    } else {
        1900 + y
    }
}

const MONTH_NAMES: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

const WEEKDAY_NAMES: [&str; 7] = [
    "sunday",
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
];

const MONTHS_ABBREV_ROOT: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const MONTHS_FULL_ROOT: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

/// 月份名匹配：全称或缩写前缀（大小写不敏感，已 lower）。
fn match_month_name(w: &str) -> Option<i64> {
    for (i, name) in MONTH_NAMES.iter().enumerate() {
        if name.starts_with(w) {
            return Some(i as i64 + 1);
        }
    }
    None
}

/// 自由格式 `clock scan`——9.1 tclGetDate.y 文法的直译面（2026-12-09
/// 重写；8.6 时代口传规则全部退役）：
/// * 文法 item 集 = time/zone/date/ordMonth/day/relspec/nmzone/iso/
///   trek/numitem——**裸单位不是 item**（runit 必须带数字；OtherTable
///   的 tomorrow/yesterday/today/now 例外）；
/// * "last" = tUNUMBER(-1)：last <weekday> = 序数 -1；last <month> =
///   date(day=-1) → 校验 invalid day；last <unit> = 相对 -1；
/// * "next" = tNEXT：next <month> = ordMonth（incr 1）；next <n>
///   <month> = incr n；next <weekday> = day 序数 2；
/// * nmzone = sign + 1/2/4 位数字（3/5+ 位 = 空 detail 语法错）；
/// * numitem：TIME+HAVEDATE 齐备时数字 = 年，否则 = 时刻（dc≤2 时，
///   dc≥3 时 h/100 与 h%100）；6 位 = tISOBAS6 日期（YYMMDD）、8 位 =
///   YYYYMMDD；
/// * 重复 item：date > time > zone > weekday > ordinalMonth 优先级的
///   "more than one …" + TCL VALUE DATE MULTIPLE；语法错 = TCL VALUE
///   DATE PARSE；
/// * 校验（ClockValidDate）：date 在席 → 月/日界；date+weekday → 星
///   期一致性；time 在席 → 时/分/秒界。
fn scan_free(
    interp: &mut Interp,
    input: &str,
    base: i64,
    tzr: &TzRes,
    validate_opt: Option<bool>,
) -> Result<Value> {
    let chars: Vec<char> = input.chars().collect();
    // 空白分词（记字符区间）。
    let mut toks: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i].is_whitespace() {
            i += 1;
            continue;
        }
        let st = i;
        while i < chars.len() && !chars[i].is_whitespace() {
            i += 1;
        }
        toks.push((st, i));
    }
    let joined = |t: (usize, usize)| -> String { chars[t.0..t.1].iter().collect() };
    if toks.is_empty() {
        return Ok(Value::from_int(base));
    }

    fn digits_of(cs: &[char]) -> Option<i64> {
        if cs.is_empty() {
            return None;
        }
        let mut acc: i64 = 0;
        for &c in cs {
            if !c.is_ascii_digit() {
                return None;
            }
            acc = acc.checked_mul(10)?.checked_add((c as u8 - b'0') as i64)?;
        }
        Some(acc)
    }
    fn digits_of_str(s: &str) -> Option<i64> {
        if s.is_empty() {
            return None;
        }
        let mut acc: i64 = 0;
        for &b in s.as_bytes() {
            if !b.is_ascii_digit() {
                return None;
            }
            acc = acc.checked_mul(10)?.checked_add((b - b'0') as i64)?;
        }
        Some(acc)
    }
    fn take_num(cs: &[char], p: &mut usize, min: usize, max: usize) -> Option<i64> {
        let st = *p;
        while *p < cs.len() && *p - st < max && cs[*p].is_ascii_digit() {
            *p += 1;
        }
        if *p - st < min {
            return None;
        }
        digits_of(&cs[st..*p])
    }
    /// ISO token 解析：Ok(None) = 不是 ISO 形；Ok(Some(..)) 成功；
    /// Err(pos) = 前缀像 ISO 但尾部有无法消费的字符（字符位相对 token）。
    fn parse_iso_tok(
        t: &[char],
    ) -> std::result::Result<Option<(i64, i64, i64, i64, i64, i64, Option<i64>)>, usize> {
        let mut p = 0usize;
        let Some(y) = take_num(t, &mut p, 4, 4) else {
            return Ok(None);
        };
        if t.get(p) != Some(&'-') {
            return Ok(None);
        }
        p += 1;
        let Some(mo) = take_num(t, &mut p, 1, 2) else {
            return Ok(None);
        };
        if t.get(p) != Some(&'-') {
            return Ok(None);
        }
        p += 1;
        let Some(d) = take_num(t, &mut p, 1, 2) else {
            return Ok(None);
        };
        let (mut h, mut mi, mut se, mut zone) = (0i64, 0i64, 0i64, None);
        if p < t.len() {
            let sep = t[p];
            if sep == 'T' || sep == 't' || sep == ' ' {
                p += 1;
                let Some(hh) = take_num(t, &mut p, 1, 2) else {
                    return Err(p);
                };
                if t.get(p) != Some(&':') {
                    return Err(p);
                }
                p += 1;
                let Some(mm) = take_num(t, &mut p, 1, 2) else {
                    return Err(p);
                };
                h = hh;
                mi = mm;
                if t.get(p) == Some(&':') {
                    p += 1;
                    let Some(ss) = take_num(t, &mut p, 1, 2) else {
                        return Err(p);
                    };
                    se = ss;
                }
                if p < t.len() {
                    match t[p] {
                        'Z' | 'z' => {
                            zone = Some(0);
                            p += 1;
                        }
                        '+' | '-' => {
                            let sign = if t[p] == '+' { 1i64 } else { -1 };
                            p += 1;
                            let Some(zh) = take_num(t, &mut p, 2, 2) else {
                                return Err(p);
                            };
                            let Some(zm) = take_num(t, &mut p, 2, 2) else {
                                return Err(p);
                            };
                            zone = Some(sign * (zh * 3600 + zm * 60));
                        }
                        _ => return Err(p),
                    }
                }
            } else {
                return Err(p);
            }
        }
        if p != t.len() {
            return Err(p);
        }
        Ok(Some((y, mo, d, h, mi, se, zone)))
    }
    /// 时刻 token：H:MM[:SS] 可带紧贴的 am/pm。Err(pos) 为尾部垃圾位。
    fn parse_time_tok(t: &[char]) -> std::result::Result<Option<(i64, i64, i64)>, usize> {
        let mut p = 0usize;
        let Some(h) = take_num(t, &mut p, 1, 2) else {
            return Ok(None);
        };
        if t.get(p) != Some(&':') {
            // 无冒号：只有紧贴 am/pm 才是时刻（"3pm"）。
            if p < t.len() {
                let rest: String = t[p..].iter().collect::<String>().to_ascii_lowercase();
                if rest == "am" || rest == "pm" {
                    return Ok(Some((meridian(h, rest == "pm"), 0, 0)));
                }
            }
            return Ok(None);
        }
        p += 1;
        let Some(mi) = take_num(t, &mut p, 1, 2) else {
            return Err(p);
        };
        let mut se = 0i64;
        if t.get(p) == Some(&':') {
            p += 1;
            let Some(x) = take_num(t, &mut p, 1, 2) else {
                return Err(p);
            };
            se = x;
        }
        let mut h = h;
        if p < t.len() {
            let rest: String = t[p..].iter().collect::<String>().to_ascii_lowercase();
            if let Some(tail) = rest.strip_prefix("am") {
                if !tail.is_empty() {
                    return Err(p);
                }
                h = meridian(h, false);
            } else if let Some(tail) = rest.strip_prefix("pm") {
                if !tail.is_empty() {
                    return Err(p);
                }
                h = meridian(h, true);
            } else {
                return Err(p);
            }
        }
        Ok(Some((h, mi, se)))
    }
    fn meridian(h: i64, pm: bool) -> i64 {
        if pm {
            if h < 12 {
                h + 12
            } else {
                h
            }
        } else if h == 12 {
            0
        } else {
            h
        }
    }

    // ── 状态 ──
    let mut adate: Option<(Option<i64>, i64, i64)> = None; // (year?, month, day)
    let mut tset: Option<(i64, i64, i64)> = None;
    let mut tset_meridian_raw: Option<i64> = None; // 12 时制换算前的原时
    let mut zone: Option<i64> = None;
    let mut weekday: Option<(usize, i64)> = None; // (dow 0=Sun..6=Sat, 序数)
    let mut ordinal_month: Option<(i64, i64)> = None; // (incr, month)
    let mut rel: Vec<(i64, FreeUnit)> = Vec::new();
    let mut ago_watermark: usize = 0;
    let mut small_secs_pre: i64 = 0;
    let syntax_err = |a: usize, b: usize| -> Error {
        // 语法错 = TCL VALUE DATE PARSE（ec 由 error.rs 消息形状识别，
        // 同 dict 子命令臂构——tclDate.c TclClockFreeScan messages 路径
        // 2716-2719）。
        Error::Msg(format!(
            "unable to convert date-time string {:?}: syntax error (characters {}-{})",
            input, a, b
        ))
    };
    let multiple_err = |msg: &str| -> Error {
        // 重复 item = "more than one …" + TCL VALUE DATE MULTIPLE
        //（tclDate.c errFlags 路径 2705-2714）。
        Error::Msg(format!(
            "unable to convert date-time string {:?}: {}",
            input, msg
        ))
    };
    let empty_err = || -> Error {
        // sign + 3/5+ 位数字：detail 空（oracle +123/+12345 钉形——
        // message 尾随 ": " 后即空）。
        Error::Msg(format!("unable to convert date-time string {:?}: ", input))
    };
    let span_of = |ti: usize| -> (usize, usize) {
        let (st, en) = toks[ti];
        if st > 0 {
            (st - 1, en - 1)
        } else {
            (0, en - 1)
        }
    };
    let more_than_one_time = || multiple_err("more than one time of day in string");

    let mut ti = 0usize;
    while ti < toks.len() {
        let raw = joined(toks[ti]);
        let lower = raw.to_ascii_lowercase();
        let core = lower.trim_end_matches(',').to_string();
        let had_comma = core.len() != lower.len();

        let tok_chars: Vec<char> = raw.chars().collect();

        // 0.5) 数值短横日期 = **年-月-日**（tclsh 实测：年 <100 走 %y
        // 窗口；月/日可越界归一化——"1-2-2000" = 2001-02-01 + 1999 天，
        // "0-0-0" = 1999-11-30）。两段数值短横 → token 尾处 syntax error。
        if core.contains('-') {
            let parts: Vec<&str> = core.split('-').collect();
            if parts.len() == 3
                && parts
                    .iter()
                    .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
            {
                let yv: i64 = parts[0].parse().unwrap();
                let y = if yv < 100 { map_two_digit_year(yv) } else { yv };
                let mo: i64 = parts[1].parse().unwrap();
                let d: i64 = parts[2].parse().unwrap();
                if adate.is_some() {
                    // 重复 date item（CLF_HAVEDATE 重复——tclDate.c
                    // errFlags 优先级头目）。
                    return Err(multiple_err("more than one date in string"));
                }
                adate = Some((Some(y), mo, d));
                ti += 1;
                continue;
            }
            if parts.len() == 2
                && parts
                    .iter()
                    .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
            {
                let e = toks[ti].1;
                return Err(syntax_err(e, e));
            }
        }

        // 1) ISO 日期（带 T 的时刻形；纯日期已由 0.5 覆盖）
        match parse_iso_tok(&tok_chars) {
            Ok(Some((y, mo, d, h, mi, se, z))) => {
                if adate.is_some() {
                    // 重复 date item（CLF_HAVEDATE 重复——tclDate.c
                    // errFlags 优先级头目）。
                    return Err(multiple_err("more than one date in string"));
                }
                adate = Some((Some(y), mo, d));
                if h != 0 || mi != 0 || se != 0 || raw.len() > 10 {
                    if tset.is_some() {
                        return Err(more_than_one_time());
                    }
                    tset = Some((h, mi, se));
                }
                if let Some(zz) = z {
                    zone = Some(zz);
                }
                ti += 1;
                continue;
            }
            Err(pos) => {
                let g = toks[ti].0 + pos;
                return Err(syntax_err(g, g));
            }
            Ok(None) => {}
        }
        // 2) 8 位数字日期 YYYYMMDD
        if core.len() == 8 && core.chars().all(|c| c.is_ascii_digit()) {
            let y: i64 = core[0..4].parse().unwrap();
            let mo: i64 = core[4..6].parse().unwrap();
            let d: i64 = core[6..8].parse().unwrap();
            if adate.is_some() {
                return Err(multiple_err("more than one date in string"));
            }
            adate = Some((Some(y), mo, d));
            ti += 1;
            continue;
        }
        // 3) 斜杠日期 M/D[/Y[Y]]
        if core.contains('/') {
            let parts: Vec<&str> = core.split('/').collect();
            if parts.len() == 2
                && parts
                    .iter()
                    .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
            {
                let mo: i64 = parts[0].parse().unwrap();
                let d: i64 = parts[1].parse().unwrap();
                if adate.is_some() {
                    // 重复 date item（CLF_HAVEDATE 重复——tclDate.c
                    // errFlags 优先级头目）。
                    return Err(multiple_err("more than one date in string"));
                }
                adate = Some((None, mo, d));
                ti += 1;
                continue;
            }
            if parts.len() == 3
                && parts
                    .iter()
                    .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
            {
                let mo: i64 = parts[0].parse().unwrap();
                let d: i64 = parts[1].parse().unwrap();
                let ys = parts[2];
                let y = if ys.len() <= 2 {
                    map_two_digit_year(ys.parse().unwrap())
                } else {
                    ys.parse().unwrap()
                };
                if adate.is_some() {
                    // 重复 date item（CLF_HAVEDATE 重复——tclDate.c
                    // errFlags 优先级头目）。
                    return Err(multiple_err("more than one date in string"));
                }
                adate = Some((Some(y), mo, d));
                ti += 1;
                continue;
            }
        }
        // 4) D-Mon-YYYY 形（token 内含 '-' 与月份名）
        if core.contains('-') {
            let parts: Vec<&str> = core.split('-').collect();
            if parts.len() == 3
                && parts[0].chars().all(|c| c.is_ascii_digit())
                && !parts[0].is_empty()
            {
                if let Some(mo) = free_month(parts[1]) {
                    let d: i64 = parts[0].parse().unwrap();
                    let y: i64 = if parts[2].chars().all(|c| c.is_ascii_digit()) {
                        let p2: i64 = parts[2].parse().unwrap();
                        if parts[2].len() <= 2 {
                            map_two_digit_year(p2)
                        } else {
                            p2
                        }
                    } else {
                        return Err(syntax_err(toks[ti].0, toks[ti].1 - 1));
                    };
                    if adate.is_some() {
                        return Err(multiple_err("more than one date in string"));
                    }
                    adate = Some((Some(y), mo, d));
                    ti += 1;
                    continue;
                }
            }
        }
        // 5) 月名优先（Mon D[, YYYY]）
        if let Some(mo) = free_month(&core) {
            let Some(nt) = toks.get(ti + 1).copied() else {
                let e = toks[ti].1;
                return Err(syntax_err(e, e));
            };
            let nraw = joined(nt);
            let ncore = nraw.trim_end_matches(',');
            let ncomma = ncore.len() != nraw.len();
            let Some(d) = digits_of_str(ncore) else {
                return Err(syntax_err(toks[ti].0, toks[ti].1 - 1));
            };
            let mut adv = 2usize;
            let mut year: Option<i64> = None;
            if ncomma {
                if let Some(yt) = toks.get(ti + 2).copied() {
                    let ys = joined(yt);
                    if ys.chars().all(|c| c.is_ascii_digit()) && !ys.is_empty() {
                        let p2: i64 = ys.parse().unwrap();
                        year = Some(if ys.len() <= 2 {
                            map_two_digit_year(p2)
                        } else {
                            p2
                        });
                        adv = 3;
                    }
                }
            } else if let Some(yt) = toks.get(ti + 2).copied() {
                let ys = joined(yt);
                // tclsh 怪形：无逗号的 4 位数字——尚未出现时刻时记作
                // HHMM 时刻（"Jan 2 2000" = Jan 2 20:00），已有时刻则
                // 当成年份（"3:04 PM Jan 2 2000"）。
                if ys.len() == 4 && ys.chars().all(|c| c.is_ascii_digit()) {
                    let v: i64 = ys.parse().unwrap();
                    if tset.is_some() {
                        year = Some(v);
                    } else {
                        tset = Some((v / 100, v % 100, 0));
                    }
                    adv = 3;
                }
            }
            if adate.is_some() {
                return Err(multiple_err("more than one date in string"));
            }
            adate = Some((year, mo, d));
            ti += adv;
            continue;
        }
        // 6) 日优先：D Mon [YYYY]
        if let Some(d) = digits_of_str(&core) {
            if let Some(nt) = toks.get(ti + 1).copied() {
                let nlow = joined(nt).to_ascii_lowercase();
                if let Some(mo) = free_month(&nlow) {
                    let mut adv = 2usize;
                    let mut year: Option<i64> = None;
                    if let Some(yt) = toks.get(ti + 2).copied() {
                        let ys = joined(yt);
                        if ys.chars().all(|c| c.is_ascii_digit()) && !ys.is_empty() {
                            let p2: i64 = ys.parse().unwrap();
                            year = Some(if ys.len() <= 2 {
                                map_two_digit_year(p2)
                            } else {
                                p2
                            });
                            adv = 3;
                        }
                    }
                    if adate.is_some() {
                        return Err(multiple_err("more than one date in string"));
                    }
                    adate = Some((year, mo, d));
                    ti += adv;
                    continue;
                }
            }
        }
        // 7) next / last（9.1 文法：next = tNEXT；last = tUNUMBER(-1)）
        if core == "next" {
            let Some(nt) = toks.get(ti + 1).copied() else {
                return Err(syntax_err(toks[ti].0, toks[ti].1 - 1));
            };
            let nlow = joined(nt).to_ascii_lowercase();
            if let Some(dow) = free_weekday(&nlow) {
                // tNEXT tDAY → day 序数 2（tclGetDate.y day 产生式）。
                if weekday.is_some() {
                    return Err(multiple_err("more than one weekday in string"));
                }
                weekday = Some((dow, 2));
                ti += 2;
                continue;
            }
            if let Some(u) = free_unit(&nlow) {
                // tNEXT runit → +1 个单位。
                rel.push((1, u));
                ti += 2;
                continue;
            }
            if let Some(mo) = free_month(&nlow) {
                // tNEXT tMONTH → ordMonth（incr 1）。
                if ordinal_month.is_some() {
                    return Err(multiple_err("more than one ordinal month in string"));
                }
                ordinal_month = Some((1, mo));
                ti += 2;
                continue;
            }
            // tNEXT tUNUMBER tMONTH → incr = n；第三词非月名 → 错误指向
            // 第三词（oracle "next 2 friday" = 7-12 钉形）。
            if let Some(yt) = toks.get(ti + 2).copied() {
                let yv = joined(toks.get(ti + 1).copied().unwrap_or(nt));
                if !yv.is_empty() && yv.chars().all(|c| c.is_ascii_digit()) {
                    let incr: i64 = yv.parse().unwrap_or(1);
                    let mo2 = free_month(&joined(yt).to_ascii_lowercase());
                    let (a, b) = (yt.0, yt.1 - 1);
                    match mo2 {
                        Some(mo2) => {
                            if ordinal_month.is_some() {
                                return Err(multiple_err("more than one ordinal month in string"));
                            }
                            ordinal_month = Some((incr, mo2));
                            ti += 3;
                            continue;
                        }
                        None => return Err(syntax_err(a, b)),
                    }
                }
            }
            return Err(syntax_err(toks[ti].0, toks[ti].1 - 1));
        }
        // "last" = tUNUMBER(-1)（OtherTable）——三种绑定：
        // * last <weekday> = day 序数 -1；
        // * last <unit> = 相对 -1；
        // * last <month> = date(day=-1) → 校验 invalid day 钉形。
        if core == "last" {
            let Some(nt) = toks.get(ti + 1).copied() else {
                return Err(syntax_err(toks[ti].0, toks[ti].1 - 1));
            };
            let nlow = joined(nt).to_ascii_lowercase();
            if let Some(dow) = free_weekday(&nlow) {
                if weekday.is_some() {
                    return Err(multiple_err("more than one weekday in string"));
                }
                weekday = Some((dow, -1));
                ti += 2;
                continue;
            }
            if let Some(u) = free_unit(&nlow) {
                rel.push((-1, u));
                ti += 2;
                continue;
            }
            if let Some(mo) = free_month(&nlow) {
                if adate.is_some() {
                    return Err(multiple_err("more than one date in string"));
                }
                adate = Some((None, mo, -1));
                ti += 2;
                continue;
            }
            return Err(syntax_err(toks[ti].0, toks[ti].1 - 1));
        }
        // 7.5) 时区缩写（tclDate.c TimezoneTable，含军事单字母
        // a=-1h…m=-12h、n=+1h…y=+12h、z=0；j 未定义）。9.1 文法：zone
        // 是自由 item（任意位置可现）；重复 = CLF_ZONE 重复面。
        if !core.is_empty() && core.chars().all(|c| c.is_ascii_alphabetic()) {
            let mil: Option<i64> = if core.len() == 1 {
                match core.as_bytes()[0] {
                    b'a'..=b'i' => Some(-((core.as_bytes()[0] - b'a' + 1) as i64) * 3600),
                    b'k'..=b'm' => Some(-((core.as_bytes()[0] - b'k' + 10) as i64) * 3600),
                    b'n'..=b'y' => Some(((core.as_bytes()[0] - b'n' + 1) as i64) * 3600),
                    b'z' => Some(0),
                    _ => None,
                }
            } else {
                None
            };
            if let Some(off) = mil.or_else(|| zone_abbrev(&core)) {
                if zone.is_some() {
                    return Err(multiple_err("more than one time zone in string"));
                }
                zone = Some(-off);
                ti += 1;
                continue;
            }
        }
        // 8) 星期名（plain = day 序数 1——tclGetDate.y day: tDAY）
        if let Some(dow) = free_weekday(&core) {
            if weekday.is_some() {
                return Err(multiple_err("more than one weekday in string"));
            }
            weekday = Some((dow, 1));
            ti += 1;
            continue;
        }
        // 9) now / today / tomorrow / yesterday（OtherTable：tSEC_UNIT
        // 0 / tDAY_UNIT ±1）
        match core.as_str() {
            "now" | "today" => {
                ti += 1;
                continue;
            }
            "stardate" => {
                // trek（tclGetDate.y trek 产生式）：tSTARDATE INTNUM
                // '.' tUNUMBER——INTNUM 无符号；形不符 → 错误指向下一
                // token 起始（oracle "stardate -310000.00" = 9-9 钉形）。
                let Some(nt) = toks.get(ti + 1).copied() else {
                    let (a, b) = span_of(ti);
                    return Err(syntax_err(a, b));
                };
                let t = joined(nt);
                let mut parts = t.split('.');
                let (num, frac) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
                let ok = !num.is_empty()
                    && num.chars().all(|c| c.is_ascii_digit())
                    && !frac.is_empty()
                    && frac.chars().all(|c| c.is_ascii_digit())
                    && parts.next().is_none();
                if !ok {
                    return Err(syntax_err(nt.0, nt.0));
                }
                let n: i64 = num.parse().unwrap_or(0);
                let f: i64 = frac.parse().unwrap_or(0);
                let year = n / 1000 + 2323 - 377;
                if adate.is_some() {
                    return Err(multiple_err("more than one date in string"));
                }
                adate = Some((Some(year), 1, 1));
                let ly = if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) {
                    366
                } else {
                    365
                };
                rel.push(((n % 1000) * ly / 1000, FreeUnit::Day));
                small_secs_pre = f * 144 * 60;
                ti += 2;
                continue;
            }
            "epoch" => {
                // tEPOCH（tclGetDate.y OtherTable）→ date 1970-01-01
                if adate.is_some() {
                    return Err(multiple_err("more than one date in string"));
                }
                adate = Some((Some(1970), 1, 1));
                ti += 1;
                continue;
            }
            "tomorrow" => {
                rel.push((1, FreeUnit::Day));
                ti += 1;
                continue;
            }
            "yesterday" => {
                rel.push((-1, FreeUnit::Day));
                ti += 1;
                continue;
            }
            _ => {}
        }
        // 10) nmzone：sign + 1/2/4 位数字 = 定值时区（tclGetDate.y
        // nmzone 产生式；3/5+ 位 = detail 空的语法错——oracle +123/
        // +12345 钉形）。token 内多段 sign-数字逐对消费（"-0001-01-01"
        // → 三 nmzone 段 → CLF_ZONE 重复面）。后随单位词则让位给相对
        // 短语（relunits: sign INTNUM runit）。
        {
            let cs: &[char] = &tok_chars;
            let nxt_unit = toks
                .get(ti + 1)
                .map(|t| free_unit(&joined(*t).to_ascii_lowercase()).is_some())
                .unwrap_or(false);
            if matches!(cs.first(), Some('+') | Some('-'))
                && cs.len() > 1
                && cs[1..]
                    .iter()
                    .all(|c| c.is_ascii_digit() || *c == '+' || *c == '-')
                && !nxt_unit
            {
                if zone.is_some() {
                    return Err(multiple_err("more than one time zone in string"));
                }
                let sign = if cs[0] == '+' { 1i64 } else { -1 };
                // 逐段（支持内嵌 sign——"-0001-01-01" 三段面）
                let mut segs: Vec<(i64, String)> = Vec::new();
                let mut cur_sign = sign;
                let mut cur = String::new();
                for &c in &cs[1..] {
                    if c == '+' || c == '-' {
                        if cur.is_empty() {
                            // 连续符号——回退未知词错误面
                            let (a, b) = span_of(ti);
                            return Err(syntax_err(a, b));
                        }
                        segs.push((cur_sign, std::mem::take(&mut cur)));
                        cur_sign = if c == '+' { 1 } else { -1 };
                    } else {
                        cur.push(c);
                    }
                }
                if !cur.is_empty() {
                    segs.push((cur_sign, cur));
                }
                for (sg, num) in segs {
                    if !matches!(num.len(), 1 | 2 | 4) {
                        return Err(empty_err());
                    }
                    if zone.is_some() {
                        return Err(multiple_err("more than one time zone in string"));
                    }
                    let n: i64 = num.parse().unwrap_or(0);
                    let math = if num.len() == 4 {
                        n % 100 + (n / 100) * 60
                    } else {
                        n * 60
                    };
                    // yyTimezone = -sign*math（分，西正）；rtcl zone 面
                    // = -yyTimezone 秒（epoch = 墙钟 - zone）。
                    zone = Some(sg * math * 60);
                }
                ti += 1;
                continue;
            }
        }
        // 11) 时刻 token（其后可跟独立的 am/pm）
        match parse_time_tok(&tok_chars) {
            Ok(Some((mut h, mi, se))) => {
                let mut adv = 1usize;
                let raw = h;
                if let Some(nt) = toks.get(ti + 1).copied() {
                    let nlow = joined(nt).to_ascii_lowercase();
                    if nlow == "am" || nlow == "pm" {
                        h = meridian(h, nlow == "pm");
                        tset_meridian_raw = Some(raw);
                        adv = 2;
                    }
                }
                if tset.is_some() {
                    return Err(more_than_one_time());
                }
                tset = Some((h, mi, se));
                ti += adv;
                continue;
            }
            Err(pos) => {
                let g = toks[ti].0 + pos;
                return Err(syntax_err(g, g));
            }
            Ok(None) => {}
        }
        // 12) 数字 + 单位（相对）/ 数字 + am|pm / 数字 + weekday（day
        // 序数）/ 裸数字（numitem：时刻或年）
        let signed: Option<i64> = {
            let mut cs: &[char] = &tok_chars;
            let mut neg = false;
            if cs.first() == Some(&'-') {
                neg = true;
                cs = &cs[1..];
            }
            digits_of(cs).map(|v| if neg { -v } else { v })
        };
        if let Some(n) = signed {
            if let Some(nt) = toks.get(ti + 1).copied() {
                let nlow = joined(nt).to_ascii_lowercase();
                if nlow == "am" || nlow == "pm" {
                    // 数字 + am/pm（"3 pm"）
                    if tset.is_some() {
                        return Err(more_than_one_time());
                    }
                    tset_meridian_raw = Some(n);
                    tset = Some((meridian(n, nlow == "pm"), 0, 0));
                    ti += 2;
                    continue;
                }
                if let Some(dow) = free_weekday(&nlow) {
                    // 数字 + weekday = day 序数 n（tclGetDate.y
                    // tUNUMBER tDAY；"2 friday" 钉形 = +8 天）。
                    if weekday.is_some() {
                        return Err(multiple_err("more than one weekday in string"));
                    }
                    weekday = Some((dow, n));
                    ti += 2;
                    continue;
                }
                if let Some(u) = free_unit(&nlow) {
                    let mut adv = 2usize;
                    rel.push((n, u));
                    // "ago" 否定**此前**（尚未被否定过的）全部相对项：
                    // "2 days 3 hours ago" = -(2d+3h)，"2 days ago 3 hours"
                    // 只否定 2 days（tclsh 实测）。
                    if let Some(agt) = toks.get(ti + 2).copied() {
                        if joined(agt).eq_ignore_ascii_case("ago") {
                            for t in &mut rel[ago_watermark..] {
                                t.0 = -t.0;
                            }
                            ago_watermark = rel.len();
                            adv = 3;
                        }
                    }
                    ti += adv;
                    continue;
                }
            }
            // 裸数字（numitem）：TIME+HAVEDATE 齐备 = 年；6 位 =
            // tISOBAS6 日期（YYMMDD）；dc≤2 = 时；dc≥3 = HHMM。
            // （8 位已被 ISO 臂收口；"-1" 已被 nmzone 臂收口。）
            if !had_comma && n >= 0 {
                if tset.is_some() && adate.is_some() {
                    adate = Some((Some(n), adate.unwrap().1, adate.unwrap().2));
                    ti += 1;
                    continue;
                }
                if core.len() == 6 {
                    let y = map_two_digit_year(n / 10000);
                    if adate.is_some() {
                        return Err(multiple_err("more than one date in string"));
                    }
                    adate = Some((Some(y), (n / 100) % 100, n % 100));
                    ti += 1;
                    continue;
                }
                if tset.is_some() {
                    return Err(more_than_one_time());
                }
                tset = if core.len() <= 2 {
                    Some((n, 0, 0))
                } else {
                    Some((n / 100, n % 100, 0))
                };
                ti += 1;
                continue;
            }
        }
        // 无法识别：字母开头的 token → 错误 span = 字母前缀段（"est5edt"
        // → 0-2、"Ja" → 2-3、"hours" → 0-4——oracle 钉形）；数字开头的
        // token → 首个非数字字符起：字母段 → 覆盖到 token 尾（"1st" →
        // 1-2），标点 → 单字符（"2000.01.02" → 4-4）。
        let (a, b) = span_of(ti);
        let mut a = a;
        let tb = &tok_chars;
        let mut q = 0usize;
        if tb[0].is_ascii_alphabetic() {
            q = tb.iter().take_while(|c| c.is_ascii_alphabetic()).count();
            return Err(syntax_err(toks[ti].0, toks[ti].0 + q - 1));
        }
        while q < tb.len() && tb[q].is_ascii_digit() {
            q += 1;
        }
        let mut b = b;
        if q > 0 && q < tb.len() {
            a = toks[ti].0 + q;
            if !tb[q].is_ascii_alphabetic() {
                b = a;
            }
        }
        let _ = had_comma;
        return Err(syntax_err(a, b));
    }

    // ── 组合 ──
    let Some((by, bmo, bd, bh, bmi, bs)) = clock_civil(base, tzr) else {
        return Ok(Value::from_int(base));
    };
    let mut y = by;
    let mut mo = bmo;
    let mut d = bd;
    let mut h = bh;
    let mut mi = bmi;
    let mut s = bs;

    let base_jdn = jdn_from_civil(by, bmo, bd);
    if let Some((ay, amo, ad)) = adate {
        y = ay.unwrap_or(by);
        mo = amo;
        d = ad;
    } else if let Some((dow, ordinal)) = weekday {
        // 相对星期（tclClock.c commit 4310-4322 直译）：
        // jd = WeekdayOnOrBefore(dow, base_jd + 6) + 7*ordinal；
        // ordinal > 0 时再 -7。
        let wbo = clock_weekday_on_or_before(dow as i64, base_jdn + 6);
        let mut jd = wbo + 7 * ordinal;
        if ordinal > 0 {
            jd -= 7;
        }
        let (ny, nm, nd) = civil_from_jdn(jd);
        y = ny;
        mo = nm;
        d = nd;
    }

    // ordMonth（tclClock.c commit 4237-4265 直译）：incr > 0 →
    // monthDiff = ordinal - month（≤0 +12），incr--；否则 monthDiff =
    // month - ordinal（≥0 -12），incr++；yyYear += incr；RelMonth +=
    // monthDiff（月算术 + 日夹取）。
    if let Some((mut incr, omo)) = ordinal_month {
        let month_diff = if incr > 0 {
            let mut md = omo - mo;
            if md <= 0 {
                md += 12;
            }
            incr -= 1;
            md
        } else {
            let mut md = mo - omo;
            if md >= 0 {
                md -= 12;
            }
            incr += 1;
            md
        };
        y += incr;
        // 月算术（RelMonth 面）：月分量加减 + 日夹到目标月长。
        let total = y * 12 + (mo - 1) + month_diff;
        let ny = total.div_euclid(12);
        let nm = total.rem_euclid(12) + 1;
        let dim = if nm == 2 && jdn_from_civil(ny, nm, 1) < GREGORIAN_CHANGE_JDN {
            days_in_month_julian(ny, 2)
        } else {
            days_in_month(ny, nm)
        };
        y = ny;
        mo = nm;
        d = d.min(dim);
    }

    let day_scale_nonzero = rel
        .iter()
        .any(|(n, u)| *n != 0 && !matches!(u, FreeUnit::Sec | FreeUnit::Min | FreeUnit::Hour));
    if adate.is_some() || weekday.is_some() || ordinal_month.is_some() || day_scale_nonzero {
        h = 0;
        mi = 0;
        s = 0;
    }
    if let Some((th, tm, tsx)) = tset {
        h = th;
        mi = tm;
        s = tsx;
    }

    // 相对量：日历级（日/周/双周/月/年）改字段，时间级（时/分/秒）改秒数。
    let mut small_secs = small_secs_pre;
    for (n, u) in &rel {
        match u {
            FreeUnit::Sec => small_secs = small_secs.saturating_add(*n),
            FreeUnit::Min => small_secs = small_secs.saturating_add(n.saturating_mul(60)),
            FreeUnit::Hour => small_secs = small_secs.saturating_add(n.saturating_mul(3600)),
            FreeUnit::Day | FreeUnit::Week | FreeUnit::Fortnight => {
                let days = match u {
                    FreeUnit::Day => *n,
                    FreeUnit::Week => n.saturating_mul(7),
                    _ => n.saturating_mul(14),
                };
                let (ny, nm, nd) = civil_from_jdn(jdn_from_civil(y, mo, d) + days);
                y = ny;
                mo = nm;
                d = nd;
            }
            FreeUnit::Month | FreeUnit::Year => {
                let months = if matches!(u, FreeUnit::Year) {
                    n.saturating_mul(12)
                } else {
                    *n
                };
                let total = y
                    .saturating_mul(12)
                    .saturating_add(mo - 1)
                    .saturating_add(months);
                let ny = total.div_euclid(12);
                let nm = total.rem_euclid(12) + 1;
                let dim = if nm == 2 {
                    if jdn_from_civil(ny, nm, 1) < GREGORIAN_CHANGE_JDN {
                        days_in_month_julian(ny, 2)
                    } else {
                        days_in_month(ny, 2)
                    }
                } else {
                    days_in_month(ny, nm)
                };
                let nd = d.min(dim);
                y = ny;
                mo = nm;
                d = nd;
            }
        }
    }

    // 校验（ClockValidDate 面自由格式路）：date 在席 → 月/日界；
    // date+weekday → 星期一致性；time 在席 → 时/分/秒界（错误形
    // `unable to convert input string: <msg>` + CLOCK invInpStr <code>
    // ——oracle compo 探针 2026-12-09 钉形）。
    if validate_opt.unwrap_or(interp.clock_cfg.validate) {
        let mut inv = |msg: &str, code: &str| -> Error {
            set_error_code(interp, &ec::clock_invinpstr(&code));
            Error::Msg(format!("unable to convert input string: {msg}"))
        };
        if adate.is_some() {
            if mo < 1 || mo > 12 {
                return Err(inv("invalid month", "month"));
            }
            if d < 1 {
                return Err(inv("invalid day", "day"));
            }
            let dim = if mo == 2 && jdn_from_civil(y, mo, 1) < GREGORIAN_CHANGE_JDN {
                days_in_month_julian(y, 2)
            } else {
                days_in_month(y, mo)
            };
            if d > dim {
                return Err(inv("invalid day", "day"));
            }
            if let Some((dow, _)) = weekday {
                let got = ((jdn_from_civil(y, mo, d) + 1).rem_euclid(7)) as usize;
                if got != dow {
                    return Err(inv("invalid day of week", "{day of week}"));
                }
            }
        }
        if let Some((th, tm, tsx)) = tset {
            let limit = if tset_meridian_raw.is_some() { 12 } else { 23 };
            let raw = tset_meridian_raw.unwrap_or(th);
            if raw > limit {
                if tset_meridian_raw.is_none() && raw == 24 {
                    // 24:00 特形 = 次日 00:00（tclClock.c aee9f2b916）。
                    if tm != 0 || tsx != 0 {
                        return Err(inv("invalid time", "time"));
                    }
                } else {
                    return Err(inv("invalid time (hour)", "hour"));
                }
            }
            if tm < 0 || tm > 59 {
                return Err(inv("invalid time (minutes)", "minutes"));
            }
            if tsx < 0 || tsx > 59 {
                return Err(inv("invalid time", "time"));
            }
        }
    }

    let epoch = if let Some(off) = zone {
        epoch_from_jdn(jdn_from_civil(y, mo, d), h, mi, s) - off
    } else {
        clock_epoch(y, mo, d, h, mi, s, tzr)
    };
    Ok(Value::from_int(epoch.saturating_add(small_secs)))
}

#[derive(Clone, Copy, PartialEq)]
enum FreeUnit {
    Sec,
    Min,
    Hour,
    Day,
    Week,
    Fortnight,
    Month,
    Year,
}

fn free_unit(w: &str) -> Option<FreeUnit> {
    match w {
        "second" | "seconds" | "sec" | "secs" => Some(FreeUnit::Sec),
        "minute" | "minutes" => Some(FreeUnit::Min),
        "hour" | "hours" => Some(FreeUnit::Hour),
        "day" | "days" => Some(FreeUnit::Day),
        "week" | "weeks" => Some(FreeUnit::Week),
        "fortnight" | "fortnights" => Some(FreeUnit::Fortnight),
        "month" | "months" => Some(FreeUnit::Month),
        "year" | "years" => Some(FreeUnit::Year),
        _ => None,
    }
}

fn free_weekday(w: &str) -> Option<usize> {
    let mut hit: Option<usize> = None;
    for (i, name) in WEEKDAY_NAMES.iter().enumerate() {
        if name.starts_with(w) {
            if hit.is_some() {
                return None;
            }
            hit = Some(i);
        }
    }
    hit
}

fn free_month(w: &str) -> Option<i64> {
    // tclsh 只收全称、三字母缩写与 "sept"（"Ja"/"Janu" 均拒，实测）。
    const ABBREV: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    for (i, (name, ab)) in MONTH_NAMES.iter().zip(ABBREV.iter()).enumerate() {
        if w == *name || w == *ab || (i == 8 && w == "sept") {
            return Some(i as i64 + 1);
        }
    }
    None
}

// ── clock add ──────────────────────────────────────────────────────────

const ADD_USAGE: &str =
    "clock add clockval|now ?number units?...?-gmt boolean? ?-locale LOCALE? ?-timezone ZONE?";

/// `clock add clockval|now ?number unit?... ?-gmt bool? ?-locale L? ?-timezone Z?`
///
/// 单位按给定顺序**顺序**作用（实测：Jan 30 +1 day +1 month = Feb 29，
/// +1 month +1 day = Mar 1）。年/月/日/周按目标时区的**日历**运算
/// （月份越界夹到月末：Jan 31 +1m = Feb 29；DST 下 +1 day 保持墙钟
/// 12:00），时/分/秒是固定秒数。
fn clock_add(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // 奇偶前置检查（ClockAddObjCmd 的 (objc & 1) == 1 面）。
    if args.len() % 2 == 0 || args.len() < 3 {
        return Err(usage_err(
            interp,
            ADD_USAGE.to_string(),
            Some("CLOCK wrongNumArgs"),
        ));
    }
    let clockval = clockval_arg(interp, &args[2])?;

    let mut pairs: Vec<(i64, String)> = Vec::new();
    let mut gmt = false;
    let mut zone: Option<String> = None;
    const ADD_OPTS: [&str; 3] = ["-gmt", "-locale", "-timezone"];
    let mut seen = [false; 3];
    let mut i = 3;
    while i < args.len() {
        let w = args[i].as_str();
        // 选项词 = 唯一前缀匹配；未命中再试计数-单位对（选项词先于对
        // 解析——oracle ClockParseFmtScnArgs CLC_OP_ADD 同序）。
        match clock_match_option(
            interp,
            &ADD_OPTS,
            w,
            ": must be -gmt, -locale, or -timezone",
        ) {
            Ok(oi) => {
                if seen[oi] {
                    return Err(clock_bad_opt_dup(interp, w));
                }
                seen[oi] = true;
                if i + 1 >= args.len() {
                    return Err(usage_err(
                        interp,
                        ADD_USAGE.to_string(),
                        Some("CLOCK wrongNumArgs"),
                    ));
                }
                let val = args[i + 1].as_str();
                match ADD_OPTS[oi] {
                    "-gmt" => {
                        gmt = strict_bool(val).ok_or_else(|| {
                            Error::Msg(format!("expected boolean value but got \"{}\"", val))
                        })?;
                    }
                    "-timezone" => {
                        zone = Some(val.to_string());
                    }
                    _ => {}
                }
                i += 2;
            }
            Err(opt_err) => {
                // 先试 Tcl 整数（0x 前缀同 tclsh）；失败即 bad option 短语。
                let count = match Value::from_str(w).as_int() {
                    Some(n) => n,
                    None => {
                        return Err(opt_err);
                    }
                };
                if i + 1 >= args.len() {
                    return Err(usage_err(
                        interp,
                        ADD_USAGE.to_string(),
                        Some("CLOCK wrongNumArgs"),
                    ));
                }
                let unit = match clock_match_unit(args[i + 1].as_str()) {
                    Ok(u) => u.to_string(),
                    Err(amb) => {
                        let u = args[i + 1].as_str();
                        set_error_code(interp, &ec::lookup_index_unit(&u));
                        return Err(Error::Msg(format!(
                            "{} unit \"{}\": must be years, months, week, weeks, days, weekdays, hours, minutes, or seconds",
                            if amb { "ambiguous" } else { "bad" },
                            u
                        )));
                    }
                };
                pairs.push((count, unit));
                i += 2;
            }
        }
    }

    if gmt && zone.is_some() {
        set_error_code(interp, ec::CLOCK_GMTWITHTIMEZONE);
        return Err(Error::Msg(
            "cannot use -gmt and -timezone in same call".to_string(),
        ));
    }

    let (tzr, _tz_key) = tz_resolve(interp, gmt, zone.as_deref())?;
    let out = apply_add(clockval, &pairs, &tzr);
    Ok(Value::from_int(out))
}

/// add 单位词解析（ClockAddObjCmd 的 units 表——恰 9 词，Tcl_
/// GetIndexFromObj 唯一前缀匹配；"da"→days、单数经前缀命中——oracle
/// pfx-add 钉形 2026-12-09）。
fn clock_match_unit(unit: &str) -> std::result::Result<&'static str, bool> {
    // Ok = 命中（canonical 词）；Err(true) = 歧义前缀；Err(false) = 无
    // 命中。歧义/无命中分别渲染 ambiguous/bad unit（oracle 钉形）。
    const UNITS: [&str; 9] = [
        "years", "months", "week", "weeks", "days", "weekdays", "hours", "minutes", "seconds",
    ];
    if let Some(k) = UNITS.iter().position(|o| *o == unit) {
        return Ok(UNITS[k]);
    }
    let hits: Vec<usize> = UNITS
        .iter()
        .enumerate()
        .filter(|(_, o)| o.starts_with(unit))
        .map(|(k, _)| k)
        .collect();
    match hits.as_slice() {
        [one] => Ok(UNITS[*one]),
        [_, _, ..] => Err(true),
        [] => Err(false),
    }
}

/// ClockWeekdaysOffs（tclClock.c:4401 移植——weekdays 单位 = 跳过周六
/// 周日的日增量；dayOfWeek = ISO 1=Mon..7=Sun，6/7 = 周末）。C 截断
/// 除法语义（Rust i64 / 同）。
fn clock_weekdays_offs(day_of_week: i64, mut offs: i64) -> i64 {
    let mut weeks = offs / 5;
    offs %= 5;
    // 负 offs 回卷（(0,-1) → (-1,4)）
    if offs < 0 {
        offs += 5;
        weeks -= 1;
    }
    offs += 7 * weeks;

    // 结果星期
    let mut day = offs % 7;
    if day < 0 {
        day += 7;
    }
    let mut res_dow = day_of_week + day;

    // 起点是周末：向周五方向调整
    if day_of_week > 5 {
        let adj = 5 - day_of_week;
        offs += adj;
        res_dow += adj;
    }
    // 落点是周末：跳到周一
    if res_dow > 5 {
        offs += 2;
    }
    offs
}

/// 按序应用各单位的调整（调用方已设好时区上下文）。
fn apply_add(mut epoch: i64, pairs: &[(i64, String)], tzr: &TzRes) -> i64 {
    for (n, unit) in pairs {
        // nothing to do if zero quantity（tclClock.c 的 !offs continue 面
        // ——0 weekdays 自周末 = 原日，clock-30.29 钉形）。
        if *n == 0 {
            continue;
        }
        match unit.as_str() {
            "seconds" => epoch = epoch.saturating_add(*n),
            "minutes" => epoch = epoch.saturating_add(n.saturating_mul(60)),
            "hours" => epoch = epoch.saturating_add(n.saturating_mul(3600)),
            "weekdays" => {
                // ClockWeekdaysOffs 移植（tclClock.c:4605 CLC_ADD_
                // WEEKDAYS 臂）——以**当前合成日期**的 ISO 星期起算，
                // 跳过周末，顺序作用于日级。
                if let Some((y, mo, d, h, mi, s)) = clock_civil(epoch, tzr) {
                    let jdn = jdn_from_civil(y, mo, d);
                    let wday0 = (jdn + 1).rem_euclid(7); // 0=Sun
                    let iso_dow = if wday0 == 0 { 7 } else { wday0 };
                    let days = clock_weekdays_offs(iso_dow, *n);
                    let (ny, nm, nd) = civil_from_jdn(jdn + days);
                    epoch = clock_epoch(ny, nm, nd, h, mi, s, tzr);
                }
            }
            "week" | "weeks" | "days" => {
                let days = if unit.starts_with("week") {
                    n.saturating_mul(7)
                } else {
                    *n
                };
                if matches!(tzr, TzRes::Utc) {
                    // UTC 无 DST：固定秒数（tclsh 对 -gmt 同）。
                    epoch = epoch.saturating_add(days.saturating_mul(86400));
                } else {
                    let Some((y, mo, d, h, mi, s)) = clock_civil(epoch, tzr) else {
                        continue;
                    };
                    let (ny, nm, nd) = civil_from_jdn(jdn_from_civil(y, mo, d) + days);
                    epoch = clock_epoch(ny, nm, nd, h, mi, s, tzr);
                }
            }
            _ => {
                // 年 / 月：日历月运算 + 月末夹取（tclsh：Jan 31 +1m =
                // Feb 29、Feb 29 +1y = Feb 28）。
                let months = if unit == "years" {
                    n.saturating_mul(12)
                } else {
                    *n
                };
                let (y, mo, d, h, mi, s) = match clock_civil(epoch, tzr) {
                    Some(t) => t,
                    None => continue,
                };
                let total = y
                    .saturating_mul(12)
                    .saturating_add(mo - 1)
                    .saturating_add(months);
                let ny = total.div_euclid(12);
                let nm = total.rem_euclid(12) + 1;
                // 月末夹取：儒略历区（< changeover 2361222）用儒略闰年规则。
                let calendar_jdn = jdn_from_civil(ny, nm, 1);
                let dim = if nm == 2 {
                    if calendar_jdn < GREGORIAN_CHANGE_JDN {
                        days_in_month_julian(ny, 2)
                    } else {
                        days_in_month(ny, 2)
                    }
                } else {
                    days_in_month(ny, nm)
                };
                let nd = d.min(dim);
                epoch = clock_epoch(ny, nm, nd, h, mi, s, tzr);
            }
        }
    }
    epoch
}

// ── 时区 / 日历辅助 ────────────────────────────────────────────────────

fn usage_err(interp: &mut Interp, usage: String, code: Option<&str>) -> Error {
    if let Some(c) = code {
        set_error_code(interp, c);
    }
    Error::Msg(format!("wrong # args: should be \"{}\"", usage))
}

// （退役：parse_zone/with_zone——libc-TZ 直连面。时区校验/装载由
// clock.tcl SetupTimeZone 钩子承担（clock-1.5.1 的 unsafe-path/not
// valid 错形即其产物）；TZ 环境切换退役——TZData 表驱动。2026-12-09
// 裁决 A C5。）

/// 严格 Tcl 布尔（clock add/scan 的 -gmt/-validate）：0/1 或六词的不含
/// 歧义前缀（tclsh：t/f/y/n 收，o 歧义拒，2 拒）。
fn strict_bool(s: &str) -> Option<bool> {
    if s.is_empty() {
        return None;
    }
    if s == "0" {
        return Some(false);
    }
    if s == "1" {
        return Some(true);
    }
    let low = s.to_ascii_lowercase();
    let mut hit: Option<bool> = None;
    for (word, val) in [
        ("false", false),
        ("true", true),
        ("no", false),
        ("yes", true),
        ("off", false),
        ("on", true),
    ] {
        if word.starts_with(&low) {
            if hit.is_some() {
                return None; // 歧义（"o"）
            }
            hit = Some(val);
        }
    }
    hit
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// 民用历反向：日号 → (年, 月, 日)。
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn is_leap(y: i64) -> bool {
    y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap(y) {
                29
            } else {
                28
            }
        }
        _ => 31,
    }
}

// ── 儒略历/格里历切换（tclDate.h:21 GREGORIAN_CHANGE_DATE——9.1 C 侧
// 历法引擎的分水岭：jd < 2361222 = 儒略历。2361222 = 1752-09-14 格里历
// （英帝国切换面），非 8.6 时代口传的 2299161/1582-10-15——oracle 实测
// 2026-12-09：`clock format -12218579516 -gmt 1`（jdn 2299169）= 儒略
// 1582-10-13，旧值误判格里历 1582-10-23；clock.test 全套钉死）。

/// JDN of the Posix epoch day (1970-01-01).
pub(crate) const JDN_POSIX_EPOCH: i64 = 2440588;
/// 儒略/格里历分水岭（tclDate.h GREGORIAN_CHANGE_DATE = 2361222）。
pub(crate) const GREGORIAN_CHANGE_JDN: i64 = 2361222;

/// 格里历 JDN（不处理切换）。
fn gregorian_jdn(y: i64, m: i64, d: i64) -> i64 {
    days_from_civil(y, m, d) + JDN_POSIX_EPOCH
}

/// 儒略历 JDN（Tcl `GetJulianDayFromEraYearMonthDay` 的 Julian 臂）。
fn julian_jdn(y: i64, m: i64, d: i64) -> i64 {
    let ym1 = y - 1;
    let mut prior = 0i64;
    for mm in 1..m {
        prior += days_in_month_julian(y, mm);
    }
    1721424 - 1 + d + prior + 365 * ym1 + ym1.div_euclid(4)
}

fn days_in_month_julian(y: i64, m: i64) -> i64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if y.rem_euclid(4) == 0 {
                29
            } else {
                28
            }
        }
        _ => 31,
    }
}

/// 民用历 → JDN：先按格里历算，落在切换点之前改用儒略历（Tcl 语义，
/// GetJulianDayFromEraYearMonthDay 的 changeover 复算——tclDate.h
/// GREGORIAN_CHANGE_DATE = 2361222）；月份先按 Tcl 的方式归约（13 月
/// → 次年 1 月）。
fn jdn_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let q = (m - 1).div_euclid(12);
    let y = y + q;
    let m = (m - 1).rem_euclid(12) + 1;
    let greg = gregorian_jdn(y, m, d);
    if greg < GREGORIAN_CHANGE_JDN {
        julian_jdn(y, m, d)
    } else {
        greg
    }
}

/// JDN → 民用历（切换点之前用儒略历逆式，之后格里历）。
///
/// 儒略历逆式（Richards）必须用向下取整的除法：截断除法对负 JDN
/// （公元前的日期，如 `clock format -100000000000000000`）会算出负的
/// 月分量，调用方随后用它切 `month_days` 即越界 panic。中间量用 i128，
/// `4 * c` 在 i64 两端不回绕。
fn civil_from_jdn(jdn: i64) -> (i64, i64, i64) {
    if jdn < GREGORIAN_CHANGE_JDN {
        let c = jdn as i128 + 32082;
        let d1 = (4 * c + 3).div_euclid(1461);
        let e = c - (1461 * d1).div_euclid(4);
        let m = (5 * e + 2).div_euclid(153);
        let day = e - (153 * m + 2) / 5 + 1;
        let month = m + 3 - 12 * (m / 10);
        (
            (d1 - 4800 + m / 10) as i64,
            month.clamp(1, 12) as i64,
            day.clamp(1, 31) as i64,
        )
    } else {
        civil_from_days(jdn - JDN_POSIX_EPOCH)
    }
}

fn epoch_from_jdn(jdn: i64, h: i64, mi: i64, s: i64) -> i64 {
    (jdn - JDN_POSIX_EPOCH) * 86400 + h * 3600 + mi * 60 + s
}

/// epoch 的日历分解（tz 面：UTC 直取；表 = tick 查表偏移；
/// :localtime = libc localtime 面——UsingC 对应物）。
fn clock_civil(epoch: i64, tzr: &TzRes) -> Option<(i64, i64, i64, i64, i64, i64)> {
    let local = epoch + tzr.off_name_at(epoch).0;
    let days = local.div_euclid(86400);
    let secs = local.rem_euclid(86400);
    let (y, mo, d) = civil_from_jdn(days + JDN_POSIX_EPOCH);
    Some((y, mo, d, secs / 3600, (secs % 3600) / 60, secs % 60))
}

/// 日历字段 → epoch（tz 面：表 = ConvertLocalToUTCUsingTable 直译；
/// :localtime = mktime（UsingC——DST 消解由 libc 承担）；UTC = JDN 直
/// 取。旧的 y>=1583 边界逻辑随 libc-TZ 链退役——表驱动历史转换由
/// TZData 承担）。
fn clock_epoch(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64, tzr: &TzRes) -> i64 {
    let local = epoch_from_jdn(jdn_from_civil(y, mo, d), h, mi, s);
    match tzr {
        TzRes::Utc => local,
        TzRes::Table(rows) => tz_to_utc(rows, local),
        TzRes::LocaltimeC => local_from_civil(y, mo, d, h, mi, s),
    }
}

/// 历法分解 → epoch（调用方已设时区；tm_isdst=-1 让 libc 自行消解
/// DST 间隙——tclsh 实测 02:30 春季跳变 +1d → 03:30）。
#[cfg(unix)]
pub(crate) fn local_from_civil(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> i64 {
    tzset_if_necessary();
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = (y - 1900) as libc::c_int;
    tm.tm_mon = (mo - 1) as libc::c_int;
    tm.tm_mday = d as libc::c_int;
    tm.tm_hour = h as libc::c_int;
    tm.tm_min = mi as libc::c_int;
    tm.tm_sec = s as libc::c_int;
    tm.tm_isdst = -1;
    unsafe { libc::mktime(&mut tm) as i64 }
}

#[cfg(not(unix))]
pub(crate) fn local_from_civil(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> i64 {
    days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + s
}

/// 纯-Rust strftime-like 格式化（见 `format_timestamp`）。历法字段 =
/// tclClock.c 历法引擎的移植面（clock_gregorian_era_year_day/
/// clock_month_day/clock_year_week_day——GetDateFields 同一套，约束②
/// 单历法引擎；changeover = tclDate.h GREGORIAN_CHANGE_DATE 2361222）。
struct DateTime {
    year: i64,   // CE 正数形（BCE 亦正——oracle %Y 钉形 314912/0005）
    month: u32,  // 1..=12
    day: u32,    // 1..=31
    hour: u32,   // 0..=23
    minute: u32, // 0..=59
    second: u32, // 0..=59
    wday: u32,   // 0=Sunday
    yday: u32,   // 0..=365（0 基）
    iso_year: i64,
    iso_week: i64,
    iso_dow: i64, // 1=Monday..7=Sunday
}

/// env(TZ) 变更序号（tzset_if_necessary 的游走面——缓存失效键）。
#[cfg(unix)]
pub(crate) static TZ_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// TzsetIfNecessary 对位：env(TZ) 变更后调 libc tzset（libc 缓存
/// TZ 解析——42.1/38.x 的 :localtime env 切换面依赖此刷新）。
#[cfg(unix)]
fn tzset_if_necessary() {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Mutex;
    static LAST_TZ: Mutex<Option<String>> = Mutex::new(None);
    static SEQ: AtomicU64 = AtomicU64::new(0);
    TZ_EPOCH.store(SEQ.load(Ordering::Relaxed), Ordering::Relaxed);
    let cur = std::env::var("TZ").ok();
    let mut last = LAST_TZ.lock().unwrap();
    if *last != cur {
        // 变更（含 unset↔set 往返）→ tzset + 序号递增（供缓存键）。
        unsafe extern "C" {
            fn tzset();
        }
        unsafe { tzset() };
        *last = cur;
        SEQ.fetch_add(1, Ordering::Relaxed);
        TZ_EPOCH.store(SEQ.load(Ordering::Relaxed), Ordering::Relaxed);
    }
}

#[cfg(not(unix))]
fn tzset_if_necessary() {}

/// env(TZ) 变更序号（tzset_if_necessary 的游走面——缓存失效键）。
#[cfg(unix)]
pub(crate) fn tz_env_seq() -> u64 {
    tzset_if_necessary();
    TZ_EPOCH.load(std::sync::atomic::Ordering::Relaxed)
}

/// env(TZ) 变更序号（非 unix 桩）。
#[cfg(not(unix))]
pub(crate) fn tz_env_seq() -> u64 {
    0
}

/// D-24：本地时区（unix = libc localtime_r：/etc/localtime + TZ 环境变
/// 量 + DST/历史转换全部由 C 库承担）。返回 (偏移秒, 缩写)。
#[cfg(unix)]
pub(crate) fn local_offset_name(epoch: i64) -> Option<(i32, String)> {
    tzset_if_necessary();
    let t = epoch as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let ok = unsafe { libc::localtime_r(&t, &mut tm) };
    if ok.is_null() {
        return None;
    }
    let off = tm.tm_gmtoff as i32;
    let name = if tm.tm_zone.is_null() {
        String::new()
    } else {
        unsafe { std::ffi::CStr::from_ptr(tm.tm_zone) }
            .to_string_lossy()
            .to_string()
    };
    Some((off, name))
}

#[cfg(not(unix))]
pub(crate) fn local_offset_name(_epoch: i64) -> Option<(i32, String)> {
    None
}

// ── 时区链（裁决 A 退役面：libc-TZ 直连 → clock.tcl 钩子 + TZData 表
// ——oracle 分层里这段在 clock.tcl（GetSystemTimeZone/SetupTimeZone/
// TZData 装载），C 引擎只做表算术（ConvertLocalToUTCUsingTable/
// UsingC 对应物）；2026-12-09 C5）──

pub(crate) type TzRows = Vec<(i64, i64, String)>;

/// 已解析时区（format/scan/add 的 tz 面单源）。
#[derive(Clone, Debug)]
pub(crate) enum TzRes {
    /// -gmt → 纯 UTC。
    Utc,
    /// TZData 表（clock.tcl SetupTimeZone 装载——tzdata 目录/zoneinfo/
    /// POSIX TZ 串/定值偏移全部在 Tcl 侧）。
    Table(TzRows),
    /// :localtime 空表 → libc mktime/localtime 面（C 的
    /// ConvertLocalToUTCUsingC 对应物——tclClock.c 保留面）。
    LocaltimeC,
}

impl TzRes {
    /// UTC → (本地秒偏移, 名字)——format 面按 tick 查表。
    fn off_name_at(&self, epoch: i64) -> (i64, String) {
        match self {
            TzRes::Utc => (0, "GMT".to_string()),
            TzRes::Table(rows) => match clock_lookup_last_transition(rows, epoch) {
                Some(idx) => {
                    let (off, name) = (rows[idx].1, rows[idx].2.clone());
                    (off, name)
                }
                None => (0, "UTC".to_string()),
            },
            TzRes::LocaltimeC => match local_offset_name(epoch) {
                Some((off, _name)) => {
                    // tzName = +hhmm(ss) 数字形（C ConvertUTCToLocalUsingC
                    // 的 buffer 面——libc tm_zone 对数值 TZ 不可用）。
                    (off as i64, super::clock_date::format_numeric_tz(off as i64))
                }
                None => (0, "UTC".to_string()),
            },
        }
    }
}

/// 解析时区上下文（ClockParseFmtScnArgs 后的 tz 面——oracle 分层：
/// 显式名走 SetupTimeZone 钩子，缺省走 GetSystemTimeZone 钩子（经
/// configure -system-tz 缓存协议），gmt 免钩子）。
fn tz_resolve(interp: &mut Interp, gmt: bool, zone: Option<&str>) -> Result<(TzRes, String)> {
    if gmt {
        return Ok((TzRes::Utc, ":GMT".to_string()));
    }
    let name = match zone {
        Some(z) => z.to_string(),
        None => {
            // C lastTZEpoch 面：env(TZ) 变更（tzset 序号游走）→ 重调
            // GetSystemTimeZone 钩子（clock-38.2 的 not-cached 面）。
            let seq = tz_env_seq();
            if interp.clock_cfg.system_tz.is_some() && interp.clock_cfg.system_tz_epoch != seq {
                interp.clock_cfg.system_tz = None;
                interp.clock_cfg.tz_cache.clear();
            }
            if let Some(tz) = interp.clock_cfg.system_tz.clone() {
                tz
            } else {
                let r = interp.eval("::tcl::clock::GetSystemTimeZone")?;
                let tz = r.as_str().to_string();
                interp.clock_cfg.system_tz = Some(tz.clone());
                interp.clock_cfg.system_tz_epoch = seq;
                tz
            }
        }
    };
    if !interp.clock_cfg.tz_cache.contains_key(&name) {
        // SetupTimeZone 钩子（幂等；装载失败 = clock.tcl 原生错形——
        // `time zone ":X" not found(: <ret>)` + CLOCK badTimeZone，逐字
        // 节即 oracle 面）。名字按原样（冒号与否——TZData 键 = 输入名）。
        interp.eval(&format!(
            "::tcl::clock::SetupTimeZone {}",
            crate::value::tcl_quote(&name)
        ))?;
    }
    let rows = tz_table(interp, &name);
    Ok((
        if rows.is_empty() {
            TzRes::LocaltimeC
        } else {
            TzRes::Table(rows)
        },
        name,
    ))
}

/// TZData(name) 阵列读取（clock_cfg 缓存；缺失/解析败 = 空表——
/// :localtime 语义）。
pub(crate) fn tz_table(interp: &mut Interp, name: &str) -> TzRows {
    if let Some(rows) = interp.clock_cfg.tz_cache.get(name) {
        return rows.clone();
    }
    let rows = interp
        .get_var(&format!("::tcl::clock::TZData({})", name))
        .ok()
        .and_then(|v| clock_parse_tzdata(v.as_str()))
        .unwrap_or_default();
    interp
        .clock_cfg
        .tz_cache
        .insert(name.to_string(), rows.clone());
    rows
}

/// 本地 → UTC（ConvertLocalToUTCUsingTable 直译——offset 收敛环，
/// 上限 8 同 C；rows 非空由 TzRes::Table 构造保证）。
fn tz_to_utc(rows: &TzRows, local_seconds: i64) -> i64 {
    let mut have: Vec<i64> = Vec::new();
    let mut seconds = local_seconds;
    loop {
        let idx = clock_lookup_last_transition(rows, seconds).unwrap_or(0);
        let offset = rows[idx].1;
        if let Some(prev) = have.iter().find(|o| **o == offset) {
            return local_seconds - prev;
        }
        if have.len() == 8 {
            return local_seconds - offset;
        }
        have.push(offset);
        seconds = local_seconds - offset;
    }
}

// ── locale 面（C6：msgcat 钩子链——EnterLocale/mcget/LocalizeFormat
// 全在 clock.tcl；rtcl 只做字典读取与 %E/%O 转换——oracle C 引擎同构）──

/// 合并 locale 字典的 Rust 读取面（LOCALE_NUMERALS = 序表——C 侧
/// lindex 语义（值作下标）；LOCALE_ERAS = {start era} 时代行表）。
#[derive(Default, Clone)]
pub(crate) struct LocaleData {
    pub numerals: Option<Vec<String>>,
    /// LOCALE_ERAS 行表 {start name startYear}（%Ey = year - startYear；
    /// startYear 缺席 = 0——clock.test roman 两/三列同面）。
    pub eras: Vec<(i64, String, i64)>,
    pub months_abbrev: Option<Vec<String>>,
    pub months_full: Option<Vec<String>>,
    pub days_abbrev: Option<Vec<String>>,
    pub days_full: Option<Vec<String>>,
    pub am: Option<String>,
    pub pm: Option<String>,
    pub bce: Option<String>,
    pub ce: Option<String>,
}

impl LocaleData {
    /// %O 值面：LOCALE_NUMERALS[值]（缺表/越界 = 两位数字原形）。
    fn o_num(&self, v: i64) -> String {
        let plain = format!("{:02}", v);
        match &self.numerals {
            Some(n) if v >= 0 && (v as usize) < n.len() => n[v as usize].clone(),
            _ => plain,
        }
    }

    fn list_of(v: Option<Value>) -> Option<Vec<String>> {
        v.and_then(|v| {
            v.as_list()
                .map(|l| l.iter().map(|i| i.as_str().to_string()).collect::<Vec<_>>())
        })
    }

    /// mcd 字典 → LocaleData（键缺席 = 退默认英文表/无表）。
    fn from_mcd(mcd: &Value) -> LocaleData {
        let get = |k: &str| -> Option<Value> { mcd.as_dict_ref().and_then(|d| d.get(k)).cloned() };
        let numerals = get("LOCALE_NUMERALS")
            .and_then(|v| v.as_list())
            .map(|l| l.iter().map(|i| i.as_str().to_string()).collect::<Vec<_>>());
        let eras = get("LOCALE_ERAS")
            .and_then(|v| v.as_list())
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| {
                        let cells = row.as_list()?;
                        if cells.len() < 2 {
                            return None;
                        }
                        Some((
                            cells[0].as_int()?,
                            cells[1].as_str().to_string(),
                            cells.get(2).and_then(|c| c.as_int()).unwrap_or(0),
                        ))
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        LocaleData {
            numerals,
            eras,
            months_abbrev: Self::list_of(get("MONTHS_ABBREV")),
            months_full: Self::list_of(get("MONTHS_FULL")),
            days_abbrev: Self::list_of(get("DAYS_OF_WEEK_ABBREV")),
            days_full: Self::list_of(get("DAYS_OF_WEEK_FULL")),
            am: get("AM").map(|v| v.as_str().to_string()),
            pm: get("PM").map(|v| v.as_str().to_string()),
            bce: get("BCE").map(|v| v.as_str().to_string()),
            ce: get("CE").map(|v| v.as_str().to_string()),
        }
    }

    /// LOCALE_NUMERALS 逆查（scan %O 面——值 → 下标）。
    fn o_rev(&self, word: &str) -> Option<i64> {
        self.numerals
            .as_ref()?
            .iter()
            .position(|n| n == word)
            .map(|i| i as i64)
    }

    /// 时代行表查找（ClockFmtToken_LocaleERAYear 对位——last start ≤
    /// 本地秒；返回 (名, startYear)；无表/未命中 = None）。
    fn era_at(&self, local_seconds: i64) -> Option<(String, i64)> {
        let mut hit: Option<(String, i64)> = None;
        for (start, era, sy) in &self.eras {
            if local_seconds >= *start {
                hit = Some((era.clone(), *sy));
            }
        }
        hit
    }
}

/// locale 字典解析（EnterLocale 目录装载 + mcget 合并字典钩子；
/// per-locale 缓存于 clock_cfg.mc_cache）。
fn locale_mcd(interp: &mut Interp, locale: Option<&str>) -> Result<(Option<Value>, String)> {
    // EnterLocale 先行（current/system 每调用重解析——mclocale 变更面
    // clock-67.4/67.5），缓存键 = 归一 locale；LocalizeFormat 的
    // LocFmtMap 键 = 归一 locale（C 的 NormLocaleObj 先解析面）。
    let norm_loc = interp
        .eval(&format!(
            "::tcl::clock::EnterLocale {}",
            crate::value::tcl_quote(locale.unwrap_or("current"))
        ))?
        .as_str()
        .to_string();
    let cached = {
        let cache = &interp.clock_cfg.mc_cache;
        cache
            .iter()
            .find(|(k, _)| k.as_str() == norm_loc)
            .map(|(_, v)| v.clone())
    };
    if let Some(mcd) = cached {
        return Ok((Some(mcd), norm_loc));
    }
    let mcd = interp.eval(&format!(
        "::tcl::clock::mcget {}",
        crate::value::tcl_quote(&norm_loc)
    ))?;
    interp
        .clock_cfg
        .mc_cache
        .insert(norm_loc.clone(), mcd.clone());
    Ok((Some(mcd), norm_loc))
}

/// gmtoff 秒 → "+HHMM"（%z 形状）。
fn render_z(off: i32) -> String {
    // ClockFormatNumericTimeZone 直译：±HHMM(SS)——秒非零补 HHMMSS。
    super::clock_date::format_numeric_tz(off as i64)
}

fn epoch_to_datetime(epoch: i64) -> DateTime {
    let secs = epoch;
    let days = secs.div_euclid(86400);
    let day_secs = secs.rem_euclid(86400) as u32;

    let hour = day_secs / 3600;
    let minute = (day_secs % 3600) / 60;
    let second = day_secs % 60;

    // 历法字段 = tclClock.c 历法引擎移植面（changeover 2361222——儒略
    // 区以 era 分解出 CE 正数年，负年/BCE 钉形 = clock.test 全套）。
    let jdn = days + JDN_POSIX_EPOCH;
    let mut f = ClockDateFields {
        julian_day: jdn,
        ..Default::default()
    };
    clock_gregorian_era_year_day(&mut f, GREGORIAN_CHANGE_JDN);
    clock_month_day(&mut f);
    clock_year_week_day(&mut f, GREGORIAN_CHANGE_JDN);

    // Day of week: 0=Sunday（JDN 连续，切换无关）。
    let wday = ((jdn + 1).rem_euclid(7)) as u32;

    DateTime {
        year: f.year,
        month: f.month as u32,
        day: f.day_of_month as u32,
        hour,
        minute,
        second,
        wday,
        // f.day_of_year 1 基（era 分解面）→ 0 基存储。
        yday: (f.day_of_year - 1) as u32,
        iso_year: f.iso8601_year,
        iso_week: f.iso8601_week,
        iso_dow: f.day_of_week,
    }
}

fn format_timestamp(epoch: i64, fmt: &str, tzr: &TzRes, ldata: Option<&LocaleData>) -> String {
    // tz 面：UTC/表/localtime（裁决 A 退役面——历史 DST 与缩写由
    // TZData 行表承担；:localtime 兜底 = libc localtime（UsingC））。
    let (eff_epoch, tz_name, tz_off) = {
        let (off, name) = tzr.off_name_at(epoch);
        (epoch + off, name, off)
    };
    let dt = epoch_to_datetime(eff_epoch);
    let mut result = String::new();
    let chars: Vec<char> = fmt.chars().collect();
    let mut i = 0;

    let short_days = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let full_days = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    let short_months = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let full_months = [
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

    while i < chars.len() {
        if chars[i] == '%' && i + 1 < chars.len() {
            i += 1;
            match chars[i] {
                'Y' => {
                    let _ = write!(result, "{:04}", dt.year);
                }
                'y' => {
                    let _ = write!(result, "{:02}", dt.year % 100);
                }
                'm' => {
                    let _ = write!(result, "{:02}", dt.month);
                }
                'd' => {
                    let _ = write!(result, "{:02}", dt.day);
                }
                'e' => {
                    let _ = write!(result, "{:>2}", dt.day);
                }
                'H' => {
                    let _ = write!(result, "{:02}", dt.hour);
                }
                'I' => {
                    let h = if dt.hour == 0 {
                        12
                    } else if dt.hour > 12 {
                        dt.hour - 12
                    } else {
                        dt.hour
                    };
                    let _ = write!(result, "{:02}", h);
                }
                'M' => {
                    let _ = write!(result, "{:02}", dt.minute);
                }
                'S' => {
                    let _ = write!(result, "{:02}", dt.second);
                }
                'p' => result.push_str(if dt.hour < 12 { "AM" } else { "PM" }),
                'P' => result.push_str(if dt.hour < 12 { "am" } else { "pm" }),
                // %a/%A/%b/%B = locale 名表（msgcat 链数据；缺表退英文
                // 根表——en 链 fallback 同形）。
                'a' => {
                    let name = ldata
                        .and_then(|l| l.days_abbrev.as_ref())
                        .and_then(|l| l.get(dt.wday as usize).cloned());
                    result.push_str(
                        &name.unwrap_or_else(|| short_days[dt.wday as usize].to_string()),
                    );
                }
                'A' => {
                    let name = ldata
                        .and_then(|l| l.days_full.as_ref())
                        .and_then(|l| l.get(dt.wday as usize).cloned());
                    result
                        .push_str(&name.unwrap_or_else(|| full_days[dt.wday as usize].to_string()));
                }
                'b' | 'h' => {
                    let name = ldata
                        .and_then(|l| l.months_abbrev.as_ref())
                        .and_then(|l| l.get(dt.month as usize - 1).cloned());
                    result.push_str(
                        &name.unwrap_or_else(|| short_months[(dt.month - 1) as usize].to_string()),
                    );
                }
                'B' => {
                    let name = ldata
                        .and_then(|l| l.months_full.as_ref())
                        .and_then(|l| l.get(dt.month as usize - 1).cloned());
                    result.push_str(
                        &name.unwrap_or_else(|| full_months[(dt.month - 1) as usize].to_string()),
                    );
                }
                // %E/%O locale 前缀（msgcat 数据——oracle C 引擎同构）。
                'E' => {
                    if i + 1 < chars.len() {
                        i += 1;
                        match chars[i] {
                            // %EC = 时代名（LOCALE_ERAS 行表——
                            // ClockFmtToken_LocaleERAYear 对位：era 命中 =
                            // 行名；无表/未命中 = 世纪两位）。
                            'C' => {
                                let era = ldata.and_then(|l| l.era_at(eff_epoch));
                                match era {
                                    Some((name, _)) => result.push_str(&name),
                                    None => {
                                        let _ = write!(result, "{:02}", dt.year.div_euclid(100));
                                    }
                                }
                            }
                            // %Ey = 时代内年（era 命中 = year - startYear，
                            // <100 走 LOCALE_NUMERALS、否则宽 2；无表 =
                            // 年两位）。
                            'y' => {
                                let era = ldata.and_then(|l| l.era_at(eff_epoch));
                                match era {
                                    Some((_, sy)) => {
                                        let v = dt.year - sy;
                                        if (0..100).contains(&v) {
                                            let s = ldata
                                                .map(|l| l.o_num(v))
                                                .unwrap_or_else(|| format!("{:02}", v));
                                            result.push_str(&s);
                                        } else {
                                            let _ = write!(result, "{:02}", v);
                                        }
                                    }
                                    None => {
                                        let v = dt.year.rem_euclid(100);
                                        let _ = write!(result, "{:02}", v);
                                    }
                                }
                            }
                            // %EJ/%Ej = 含分数儒略日（ClockFmtToken_
                            // JDN_Proc :2844 直译——整数部 + 当日秒折
                            // 8 位小数（尾零修剪）；.0/.5 特形；负 JD
                            // 的 -0.x 面同 C）。
                            'J' | 'j' => {
                                let offs: i64 = if chars[i] == 'J' { 0 } else { 43200 };
                                let mut int_jd = eff_epoch.div_euclid(86400) + JDN_POSIX_EPOCH;
                                let mut fract = eff_epoch.rem_euclid(86400) - offs;
                                if fract < 0 {
                                    int_jd -= 1;
                                    fract += 86400;
                                }
                                // 负 JD 面（avoid jump over 0）：先调整后
                                // 打印（C :2865-2880 直译——intJD++ 至 0 时
                                // 补 "-" 前缀并反化当日秒）。
                                if fract != 0 && int_jd < 0 {
                                    int_jd += 1;
                                    if int_jd == 0 {
                                        result.push('-');
                                    }
                                    fract = 86400 - fract;
                                }
                                let _ = write!(result, "{}", int_jd);
                                if fract == 0 {
                                    result.push_str(".0");
                                } else if fract == 43200 {
                                    result.push_str(".5");
                                } else {
                                    let frac8 = ((fract as f64) * 1e8 / 86400.0 + 0.5) as i64;
                                    let mut fs = format!("{:08}", frac8);
                                    while fs.ends_with('0') {
                                        fs.pop();
                                    }
                                    result.push('.');
                                    result.push_str(&fs);
                                }
                            }
                            // %EE = 时代词（ClockFmtToken_LocaleERA_Proc
                            // ——BCE/CE msgcat 键 + b.c.e./c.e./b.c./a.d.
                            // 常量池；BCE 位面）。
                            'E' => {
                                let bce = ldata
                                    .and_then(|l| l.bce.clone())
                                    .unwrap_or_else(|| "B.C.E.".to_string());
                                let ce = ldata
                                    .and_then(|l| l.ce.clone())
                                    .unwrap_or_else(|| "C.E.".to_string());
                                // BCE 面 = 公元前（CE 起点 -62135769600
                                // 之前——oracle 55.3/55.4 钉形；rtcl 的
                                // dt.year 恒 CE 正数年，负 epoch 由
                                // epoch_to_datetime 的儒略链分解出 year）。
                                let is_bce = eff_epoch < -62135769600i64;
                                if is_bce {
                                    result.push_str(&bce);
                                } else {
                                    result.push_str(&ce);
                                }
                            }
                            // %Es = localSeconds（本地名义秒——时区依赖）。
                            's' => {
                                let _ = write!(result, "{}", eff_epoch);
                            }
                            other => {
                                result.push('%');
                                result.push('E');
                                result.push(other);
                            }
                        }
                    }
                }
                'O' => {
                    if i + 1 < chars.len() {
                        i += 1;
                        let plain: i64 = match chars[i] {
                            'd' => dt.day as i64,
                            'e' => dt.day as i64,
                            'H' => dt.hour as i64,
                            'I' => {
                                let h = match dt.hour {
                                    0 => 12,
                                    13..=23 => dt.hour - 12,
                                    h => h,
                                };
                                h as i64
                            }
                            'k' => dt.hour as i64,
                            'l' => match dt.hour {
                                0 => 12i64,
                                13..=23 => (dt.hour - 12) as i64,
                                h => h as i64,
                            },
                            'M' => dt.minute as i64,
                            'S' => dt.second as i64,
                            'm' => dt.month as i64,
                            'y' => dt.year.rem_euclid(100),
                            'w' | 'u' => dt.wday as i64,
                            _ => -1,
                        };
                        if plain >= 0 {
                            let s = ldata
                                .map(|l| l.o_num(plain))
                                .unwrap_or_else(|| format!("{:02}", plain));
                            result.push_str(&s);
                        } else {
                            result.push('%');
                            result.push('O');
                        }
                    }
                }
                'j' => {
                    let _ = write!(result, "{:03}", dt.yday + 1);
                }
                'w' => {
                    let _ = write!(result, "{}", dt.wday);
                }
                // %u = ISO 星期（Mon=1..Sun=7）；%C = 世纪（{:02}，超出
                // 两位自然展开）；%G/%V = ISO 年/周（oracle ancient 钉形
                // 1582-41-6 / 314912-04-7）。
                'u' => {
                    let _ = write!(result, "{}", dt.iso_dow);
                }
                'C' => {
                    let _ = write!(result, "{:02}", dt.year.div_euclid(100));
                }
                'G' => {
                    let _ = write!(result, "{:04}", dt.iso_year);
                }
                // %g = ISO 年两位（oracle clock-3.* 钉形 71/72）。
                'g' => {
                    let _ = write!(result, "{:02}", dt.iso_year.rem_euclid(100));
                }
                'V' => {
                    let _ = write!(result, "{:02}", dt.iso_week);
                }
                // %U/%W = 年内周数（周日/周一首日，首周前计 0）。
                'U' => {
                    let _ = write!(result, "{:02}", (dt.yday + 7 - dt.wday) / 7);
                }
                'W' => {
                    let wm = (dt.wday + 6) % 7;
                    let _ = write!(result, "{:02}", (dt.yday + 7 - wm) / 7);
                }
                // %N = 空格补宽月；%k = 空格补宽时；%l = 空格补宽 12 时。
                'N' => {
                    let _ = write!(result, "{:>2}", dt.month);
                }
                'k' => {
                    let _ = write!(result, "{:>2}", dt.hour);
                }
                'l' => {
                    let h12 = match dt.hour {
                        0 => 12,
                        13..=23 => dt.hour - 12,
                        h => h,
                    };
                    let _ = write!(result, "{:>2}", h12);
                }
                'Z' => result.push_str(&tz_name),
                'z' => result.push_str(&render_z(tz_off as i32)),
                // %Q = Stardate（ClockFmtToken_StarDate_Proc 直译）：
                // "Stardate " + (year-RODDENBERRY 宽 2) + fractYear
                // 宽 3 + '.' + secondOfDay/8640 宽 1。
                'Q' => {
                    result.push_str("Stardate ");
                    let _ = write!(result, "{:02}", dt.year - 1946);
                    let v = dt.yday as i64; // 0 基 day-of-year
                    let leap = if dt.year % 4 == 0 && (dt.year % 100 != 0 || dt.year % 400 == 0) {
                        366i64
                    } else {
                        365i64
                    };
                    let fract_year = 1000 * v / leap;
                    let _ = write!(result, "{:03}", fract_year);
                    result.push('.');
                    let sod = dt.hour as i64 * 3600 + dt.minute as i64 * 60 + dt.second as i64;
                    let mut tenth = sod / (SECONDS_PER_DAY / 10);
                    if tenth < 0 {
                        tenth = 10 + tenth;
                    }
                    let _ = write!(result, "{}", tenth);
                }
                'n' => result.push('\n'),
                't' => result.push('\t'),
                '%' => result.push('%'),
                's' => {
                    let _ = write!(result, "{}", epoch);
                }
                // %J = 儒略日号（本地当日 00:00 的 JDN——
                // tclClockFmt.c 的 %J 面）。
                'J' => {
                    // %J = 儒略日号（宽 7 零补——FmtSTokenMap
                    // 'J' 的 minSize 7 面）。
                    let _ = write!(
                        result,
                        "{:07}",
                        eff_epoch.div_euclid(86400) + JDN_POSIX_EPOCH
                    );
                }
                'c' => {
                    // Locale date/time: %a %b %e %H:%M:%S %Y
                    let _ = write!(
                        result,
                        "{} {} {:>2} {:02}:{:02}:{:02} {:04}",
                        short_days[dt.wday as usize],
                        short_months[(dt.month - 1) as usize],
                        dt.day,
                        dt.hour,
                        dt.minute,
                        dt.second,
                        dt.year
                    );
                }
                'D' | 'x' => {
                    // %m/%d/%Y（oracle 钉形 11/14/2023——tclClockFmt.c
                    // 与 C locale 的 %x 同形）
                    let _ = write!(result, "{:02}/{:02}/{:04}", dt.month, dt.day, dt.year);
                }
                'X' | 'T' => {
                    // %H:%M:%S
                    let _ = write!(result, "{:02}:{:02}:{:02}", dt.hour, dt.minute, dt.second);
                }
                'R' => {
                    // %H:%M
                    let _ = write!(result, "{:02}:{:02}", dt.hour, dt.minute);
                }
                other => {
                    result.push('%');
                    result.push(other);
                }
            }
        } else {
            result.push(chars[i]);
        }
        i += 1;
    }
    result
}

// ── ::tcl::clock:: date-dict helpers（tclClock.c 源移植，2026-12-05）──
//
// C 契约（ClockGetdatefieldsObjCmd/ConvertlocaltoutcObjCmd/
// Getjulianday*ObjCmd/TclSafeCatchCmd + 内部 GetGregorianEraYearDay/
// GetMonthDay/GetYearWeekDay/GetJulianDayFromEraYearMonthDay/
// TclIsGregorianLeapYear/WeekdayOnOrBefore/TclClockLookupLastTransition）：
// date-dict 协议（era CE|BCE 精确、iso8601Year/Week、julianDay 写回）+
// TZData 表（{start offset dst name} 行、二分取 last ≤ tick、
// localSeconds = seconds + tzOffset）+ 儒略日历（changeover 分水岭：
// jd < changeover → 儒略历重算——tclDate.h 常量）。

const FOUR_CENTURIES: i64 = 146097;
const JDAY_1_JAN_1_CE_JULIAN: i64 = 1721424;
const JDAY_1_JAN_1_CE_GREGORIAN: i64 = 1721426;
const FOUR_YEARS: i64 = 1461;
const ONE_YEAR: i64 = 365;
const ONE_CENTURY_GREGORIAN: i64 = 36524;
const JDAY_POSIX_EPOCH: i64 = 2440588;
pub(crate) const SECONDS_PER_DAY: i64 = 86400;

static DAYS_IN_PRIOR_MONTHS: [[i64; 13]; 2] = [
    [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334, 365],
    [0, 31, 60, 91, 121, 152, 182, 213, 244, 274, 305, 335, 366],
];

#[derive(Default, Clone, Debug)]
pub(crate) struct ClockDateFields {
    pub local_seconds: i64,
    pub seconds: i64,
    pub tz_name: String,
    pub tz_offset: i64,
    pub julian_day: i64,
    /// CLF_BGREG：儒略历适用（jd < changeover）时置位。
    pub bgreg: bool,
    pub bce: bool,
    pub year: i64,
    pub day_of_year: i64,
    pub month: i64,
    pub day_of_month: i64,
    pub iso8601_year: i64,
    pub iso8601_week: i64,
    pub day_of_week: i64,
    /// yyHour/yyMinutes/yySecondOfDay/yySecondOfDay（扫描中间量——
    /// tclDate.h TclDateFields 尾段；Default::default() = 0）。
    pub hour: i32,
    pub minutes: i32,
    pub second_of_min: i64,
    pub second_of_day: i64,
}

/// TclIsGregorianLeapYear（tclClock.c:2943-2971）。
pub(crate) fn clock_is_greg_leap(f: &ClockDateFields) -> bool {
    let year = if f.bce { 1 - f.year } else { f.year };
    if year % 4 != 0 {
        false
    } else if f.bgreg {
        true
    } else if year % 400 == 0 {
        true
    } else {
        year % 100 != 0
    }
}

/// GetJulianDayFromEraYearMonthDay（tclClock.c:2776-2881）：公历式直算
///（JD_GREG-1 + day + dipm + 365·ym1 + ym1o4 - ym1o100 + ym1o400）；
/// jd < changeover → 儒略历重算（JD_JUL-1 + … + ym1o4）。
pub(crate) fn clock_jd_from_monthday(f: &mut ClockDateFields, changeover: i64) {
    let mut year = if f.bce { 1 - f.year } else { f.year };
    let mm1 = f.month - 1;
    let mut q = mm1 / 12;
    let mut r = mm1 % 12;
    if r < 0 {
        r += 12;
        q -= 1;
    }
    year += q;
    let month = r + 1;
    let ym1 = year - 1;
    f.bgreg = false;
    if year < 1 {
        f.bce = true;
        f.year = 1 - year;
    } else {
        f.bce = false;
        f.year = year;
    }
    let ym1o4 = ym1.div_euclid(4);
    let ym1o100 = ym1.div_euclid(100);
    let ym1o400 = ym1.div_euclid(400);
    f.julian_day = JDAY_1_JAN_1_CE_GREGORIAN - 1
        + f.day_of_month
        + DAYS_IN_PRIOR_MONTHS[clock_is_greg_leap(f) as usize][month as usize - 1]
        + ONE_YEAR * ym1
        + ym1o4
        - ym1o100
        + ym1o400;
    if f.julian_day < changeover {
        f.bgreg = true;
        f.julian_day = JDAY_1_JAN_1_CE_JULIAN - 1
            + f.day_of_month
            + DAYS_IN_PRIOR_MONTHS[(year % 4 == 0) as usize][month as usize - 1]
            + ONE_YEAR * ym1
            + ym1o4;
    }
}

/// GetGregorianEraYearDay（tclClock.c:2585-2665 逐行直译）：jd → 公历
/// 400/100/4/1 年分解 + dayOfYear + era（C 截断除法 + 显式负日修正）。
pub(crate) fn clock_gregorian_era_year_day(f: &mut ClockDateFields, changeover: i64) {
    let mut day;
    let mut year = 1i64;
    if f.julian_day >= changeover {
        f.bgreg = false;
        day = f.julian_day - JDAY_1_JAN_1_CE_GREGORIAN;
        let mut n = day / FOUR_CENTURIES;
        day %= FOUR_CENTURIES;
        if day < 0 {
            day += FOUR_CENTURIES;
            n -= 1;
        }
        year += 400 * n;
        let mut n = day / ONE_CENTURY_GREGORIAN;
        day %= ONE_CENTURY_GREGORIAN;
        if n > 3 {
            n = 3;
            day += ONE_CENTURY_GREGORIAN;
        }
        year += 100 * n;
    } else {
        f.bgreg = true;
        day = f.julian_day - JDAY_1_JAN_1_CE_JULIAN;
    }
    let mut n = day / FOUR_YEARS;
    day %= FOUR_YEARS;
    if day < 0 {
        day += FOUR_YEARS;
        n -= 1;
    }
    year += 4 * n;
    let mut n = day / ONE_YEAR;
    day %= ONE_YEAR;
    if n > 3 {
        n = 3;
        day += 365;
    }
    year += n;
    if year <= 0 {
        f.bce = true;
        f.year = 1 - year;
    } else {
        f.bce = false;
        f.year = year;
    }
    f.day_of_year = day + 1;
}

/// GetMonthDay（tclClock.c:2680-2715）：dayOfYear → month/dayOfMonth
///（估月 + 前后校正，dipm 按闰年表）。
pub(crate) fn clock_month_day(f: &mut ClockDateFields) {
    let mut day = f.day_of_year;
    let dipm = &DAYS_IN_PRIOR_MONTHS[clock_is_greg_leap(f) as usize];
    let mut month = (day * 12) / dipm[12];
    loop {
        // 前向校正只动月游标（day 的扣减在循环外按最终 month 一次
        // 完成——C :2703-2709 逐行；master 版多扣一次 day 的移植错在
        // day-of-year ≥ 60 的前向走查面发作——clock-2.x 钉形 2026-12-10）。
        if day > dipm[month as usize] {
            if month >= 11 || day <= dipm[month as usize + 1] {
                break;
            }
            month += 1;
        } else {
            if month == 0 {
                break;
            }
            month -= 1;
        }
    }
    day -= dipm[month as usize];
    f.month = month + 1;
    f.day_of_month = day;
}

/// WeekdayOnOrBefore（tclClock.c:2989-3003）：dow（Sun==0/7）该日或
/// 其前的最近日期。
pub(crate) fn clock_weekday_on_or_before(day_of_week: i64, julian_day: i64) -> i64 {
    let mut k = (day_of_week + 6) % 7;
    if k < 0 {
        k += 7;
    }
    julian_day - ((julian_day - k) % 7)
}

/// GetJulianDayFromEraYearWeekDay（tclClock.c:2930-2965）：iso 年 1 月
/// 4 日 → WeekdayOnOrBefore(1, jd) = 第 1 周周一；jd = 一 + 7·(week-1)
/// + dow-1。
pub(crate) fn clock_jd_from_weekday(f: &mut ClockDateFields, changeover: i64) {
    let mut first_week = ClockDateFields {
        bce: f.bce,
        year: f.iso8601_year,
        month: 1,
        day_of_month: 4,
        ..Default::default()
    };
    clock_jd_from_monthday(&mut first_week, changeover);
    let first_monday = clock_weekday_on_or_before(1, first_week.julian_day);
    f.julian_day = first_monday + 7 * (f.iso8601_week - 1) + f.day_of_week - 1;
    if f.julian_day >= changeover {
        f.bgreg = false;
    } else {
        f.bgreg = true;
    }
}

/// GetYearWeekDay（tclClock.c:2493-2560）：julianDay-3 的参照年定
/// iso 年（±1 修正），week/dow 由周一分界推出（Mon..Sun = 1..7）。
pub(crate) fn clock_year_week_day(f: &mut ClockDateFields, changeover: i64) {
    let mut temp = ClockDateFields {
        julian_day: f.julian_day - 3,
        ..Default::default()
    };
    clock_gregorian_era_year_day(&mut temp, changeover);
    if temp.bce {
        temp.iso8601_year = temp.year - 1;
    } else {
        temp.iso8601_year = temp.year + 1;
    }
    temp.iso8601_week = 1;
    temp.day_of_week = 1;
    clock_jd_from_weekday(&mut temp, changeover);
    if f.julian_day < temp.julian_day {
        if temp.bce {
            temp.iso8601_year += 1;
        } else {
            temp.iso8601_year -= 1;
        }
        clock_jd_from_weekday(&mut temp, changeover);
    }
    f.iso8601_year = temp.iso8601_year;
    let day_of_fiscal_year = f.julian_day - temp.julian_day;
    f.iso8601_week = (day_of_fiscal_year / 7) + 1;
    f.day_of_week = (day_of_fiscal_year + 1) % 7;
    if f.day_of_week < 1 {
        f.day_of_week += 7;
    }
}

/// TclClockLookupLastTransition（tclClock.c:2400-2445）：TZData 行表
/// 二分取 start ≤ tick 的最后一行。
pub(crate) fn clock_lookup_last_transition<T>(rows: &[T], tick: i64) -> Option<usize>
where
    T: FirstCell,
{
    if rows.is_empty() {
        return None;
    }
    let mut l = 0usize;
    let mut u = rows.len() - 1;
    while l < u {
        let m = (l + u + 1) / 2;
        let comp = rows[m].first_cell()?;
        if tick >= comp {
            l = m;
        } else {
            u = m - 1;
        }
    }
    Some(l)
}

/// 解析 TZData 变量值 → 行表（每行 {start offset dst name}，start/offset
/// 整数化；name 保留字符串）。行不足 4 格 = 解析失败面（oracle 钉形：
/// ConvertLocalToUTC 对 3 格表仍报 localseconds-not-found——表协议不
/// 完整即走错误路）。
pub(crate) trait FirstCell {
    fn first_cell(&self) -> Option<i64>;
}
impl FirstCell for Vec<i64> {
    fn first_cell(&self) -> Option<i64> {
        self.first().copied()
    }
}
impl FirstCell for (i64, i64, String) {
    fn first_cell(&self) -> Option<i64> {
        Some(self.0)
    }
}

fn clock_parse_tzdata(val: &str) -> Option<Vec<(i64, i64, String)>> {
    let rows = Value::from_str(val).as_list()?;
    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        let cells = row.as_list()?;
        // 行 = {start offset dst ?name?}——name 缺省格 = tzName {}
        //（oracle：3 格行 TZData(:FOO)={0 0 0} 的 GetDateFields 成功
        // 且 tzName {} 钉形）。
        if cells.len() < 3 {
            return None;
        }
        let start = cells[0].as_int()?;
        let offset = cells[1].as_int()?;
        let name = cells
            .get(3)
            .map(|v| v.as_str().to_string())
            .unwrap_or_default();
        out.push((start, offset, name));
    }
    Some(out)
}

/// `::tcl::clock::GetDateFields seconds timezone changeover` —
/// tclClock.c:1490 ClockGetdatefieldsObjCmd + 内部 ClockGetDateFields。
/// TZData 变量缺失 = 裸 boot 钉形（`can't read "…TZData(<tz>)": no
/// such variable`）；在表 → 二分取适用行 → localSeconds = seconds +
/// offset → 全字段字典（14 键序 = oracle 输出序）。
fn clock_get_date_fields(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // 分发约定：args = [调用名, 子命令, seconds, tz, changeover]——
    // usage 头 = split 调用名（::tcl::clock::GetDateFields）或
    // 「调用名 子命令」顶层形（objv 重写）。
    if args.len() != 5 {
        return Err(Error::wrong_args_with_usage(
            clock_helper_head(args),
            5,
            args.len(),
            "seconds timezone changeover",
        ));
    }
    let seconds = args[2]
        .as_int()
        .ok_or_else(|| Error::Msg(format!("expected integer but got \"{}\"", args[2].as_str())))?;
    let tz = args[3].as_str().to_string();
    let changeover = args[4]
        .as_int()
        .ok_or_else(|| Error::Msg(format!("expected integer but got \"{}\"", args[4].as_str())))?;
    let tz_var = format!("::tcl::clock::TZData({})", tz);
    // ClockGetTZData 读缺失透传 get_var 原生错形（E1 批修正：数组在
    // 席元素缺 = "no such element in array"、数组缺 = no such
    // variable——曾一律覆写 VarUndefined，与 oracle 实测 diverge）。
    let table_str = interp.get_var(&tz_var)?.as_str().to_string();
    let rows = clock_parse_tzdata(&table_str)
        .ok_or_else(|| Error::Msg("key \"localseconds\" not found in dictionary".to_string()))?;
    let mut f = ClockDateFields {
        seconds,
        ..Default::default()
    };
    match clock_lookup_last_transition(&rows, seconds) {
        Some(idx) => {
            let (start, offset, name) = &rows[idx];
            let _ = start;
            f.tz_offset = *offset;
            // 3 格行（name 缺省格）：oracle 的 tzName = 未初始化泄漏
            //（随调用史变——clk2 干净态 {}、矩阵探针调用史后 = 调用
            // 名；顶层形甚至段错误）= **UB 面，不可钉**。rtcl 取空串
            //（干净态形）；可移植 parity 走 4 格行（探针已改）。
            f.tz_name = name.clone();
        }
        None => {
            return Err(Error::Msg(
                "key \"localseconds\" not found in dictionary".to_string(),
            ));
        }
    }
    f.local_seconds = f.seconds + f.tz_offset;
    f.julian_day = f.local_seconds.div_euclid(SECONDS_PER_DAY) + JDAY_POSIX_EPOCH;
    clock_gregorian_era_year_day(&mut f, changeover);
    clock_month_day(&mut f);
    clock_year_week_day(&mut f, changeover);
    let pairs: Vec<(Value, Value)> = vec![
        ("localSeconds".into(), Value::from_int(f.local_seconds)),
        ("seconds".into(), Value::from_int(f.seconds)),
        ("tzName".into(), Value::from_str(&f.tz_name)),
        ("tzOffset".into(), Value::from_int(f.tz_offset)),
        ("julianDay".into(), Value::from_int(f.julian_day)),
        ("gregorian".into(), Value::from_int((!f.bgreg) as i64)),
        (
            "era".into(),
            Value::from_str(if f.bce { "BCE" } else { "CE" }),
        ),
        ("year".into(), Value::from_int(f.year)),
        ("dayOfYear".into(), Value::from_int(f.day_of_year)),
        ("month".into(), Value::from_int(f.month)),
        ("dayOfMonth".into(), Value::from_int(f.day_of_month)),
        ("iso8601Year".into(), Value::from_int(f.iso8601_year)),
        ("iso8601Week".into(), Value::from_int(f.iso8601_week)),
        ("dayOfWeek".into(), Value::from_int(f.day_of_week)),
    ]
    .into_iter()
    .map(|(k, v)| (Value::from_str(k), v))
    .collect();
    Ok(Value::from_dict_pairs(&pairs))
}

/// `::tcl::clock::ConvertLocalToUTC dict timezone changeover` —
/// tclClock.c:1401 ClockConvertlocaltoutcObjCmd + :1859 ConvertLocalToUTC
/// + :2007 ConvertLocalToUTCUsingTable（ARCH-TODO E1，2026-12-05 源移植；
/// 此前 = 恒错桩，探针键名小写 localseconds 被误钉为「表协议不完整」
/// ——真实查找键是 LIT_LOCALSECONDS = "localSeconds" 驼峰）。
///
/// 移植取舍（与 C 的差异面）：lastTZOffsCache 缓存与 :GMT 指针等值
/// 快径不移植——指针等值仅 clock.tcl 内部驻留字面可命中，脚本面不可
/// 观测（oracle 实测：脚本传 ":GMT" 同走表路径，TZData(:GMT) 缺席即
/// 报 no such element in array）；:localtime 的 mktime 路径（rowc==0
/// → ConvertLocalToUTCUsingC）未移植——TZData(:localtime) = 空表在席
/// 时 rtcl 报 localseconds-not-found（KNOWN-STUBS 立案；bare 环境
/// TZData 缺席先于该分支报数组错误，两态探针同形）；DST-hole 的
/// localSeconds 失效标记不可观测（Cmd 体只 DictObjPut "seconds"）。
fn clock_convert_local_to_utc(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 5 {
        return Err(Error::wrong_args_with_usage(
            clock_helper_head(args),
            5,
            args.len(),
            "dict timezone changeover",
        ));
    }
    // dict get localSeconds（:1424 LIT_LOCALSECONDS = "localSeconds"
    // 驼峰；缺键错误文案 = :1439 字面小写 localseconds）。非 dict =
    // dict 解析原生错形（oracle: notadict → missing value to go with
    // key——parse_dict 同源）。
    let dict = args[2].clone();
    let mut entries = super::dict::parse_dict(interp, &dict)?;
    let local_seconds = entries
        .get("localSeconds")
        .ok_or_else(|| Error::Msg("key \"localseconds\" not found in dictionary".to_string()))?;
    // :1437 TclGetWideIntFromObj(localSeconds) 先于 :1438
    // TclGetIntFromObj(changeover)——次序钉形（localSeconds 非整数时
    // changeover 的合法性不参与）。
    let local_seconds = local_seconds.as_int().ok_or_else(|| {
        Error::Msg(format!(
            "expected integer but got \"{}\"",
            local_seconds.as_str()
        ))
    })?;
    let changeover = args[4]
        .as_int()
        .ok_or_else(|| Error::Msg(format!("expected integer but got \"{}\"", args[4].as_str())))?;
    let _ = changeover;
    let tz = args[3].as_str().to_string();
    // ClockGetTZData → TZData(tz)：缺失 = get_var 原生错形透传（数组
    // 在席元素缺 = no such element in array、数组缺 = no such
    // variable——oracle 逐字节同形，2026-12-05 实测；GetDateFields 的
    // VarUndefined 覆写同步修正为透传）。
    let tz_var = format!("::tcl::clock::TZData({})", tz);
    let table_str = interp.get_var(&tz_var)?.as_str().to_string();
    let rows = clock_parse_tzdata(&table_str)
        .ok_or_else(|| Error::Msg("key \"localseconds\" not found in dictionary".to_string()))?;
    // ConvertLocalToUTCUsingTable（:2007）：初值 localSeconds，二分取
    // 适用行 offset，seconds = localSeconds - offset 重查；offset 在
    // have[] 复现 = 收敛（防 spring-forward 死循环，上限 8 同 C
    // :2032——越限 C 是 Tcl_Panic，rtcl 按收敛面处理，不可达）。
    let mut have: Vec<(i64, String)> = Vec::new();
    let mut seconds = local_seconds;
    let utc = loop {
        let idx = clock_lookup_last_transition(&rows, seconds).ok_or_else(|| {
            Error::Msg("key \"localseconds\" not found in dictionary".to_string())
        })?;
        let (start, offset, name) = &rows[idx];
        let _ = start;
        let offset = *offset;
        if let Some(i) = have.iter().position(|(o, _)| *o == offset) {
            break local_seconds - have[i].0;
        }
        if have.len() == 8 {
            break local_seconds - offset;
        }
        have.push((offset, name.clone()));
        seconds = local_seconds - offset;
    };
    // Cmd 体（:1449）：结果 = 输入字典 DictObjPut "seconds"——其余
    // 键原样保留（tzName/tzOffset/julianDay 不回写：oracle 钉形 dst
    // 案例输出 stale tzName EST/tzOffset 0 实证；DictMap::Ordered
    // insert 在席键保位）。
    entries.insert("seconds".to_string(), Value::from_int(utc));
    Ok(Value::from_dict_cached(entries))
}

/// FetchEraField/FetchIntField（tclClock.c:1644-1681）：era 精确
/// CE|BCE（`bad era "<v>": must be CE or BCE`）、缺键
/// `expected key(s) not found in dictionary`、非整数
/// `expected integer but got "<v>"`。
fn clock_fetch_era(interp: &mut Interp, dict: &Value) -> Result<bool> {
    // 脚本面字典 = 字符串字面量（C 侧 Tcl_GetObj 内化对位 = parse_dict
    // 单源——as_dict_ref 只认已物化的 dict 表示，字面量即 missing-key
    // 误报，rtcl 根因修正 2026-12-09）。
    let entries = super::dict::parse_dict(interp, dict)?;
    let Some(v) = entries.get("era").cloned() else {
        return Err(Error::Msg(
            "expected key(s) not found in dictionary".to_string(),
        ));
    };
    match v.as_str() {
        "CE" => Ok(false),
        "BCE" => Ok(true),
        other => Err(Error::Msg(format!(
            "bad era \"{}\": must be CE or BCE",
            other
        ))),
    }
}

fn clock_fetch_int(interp: &mut Interp, dict: &Value, key: &str) -> Result<i64> {
    let entries = super::dict::parse_dict(interp, dict)?;
    let Some(v) = entries.get(key).cloned() else {
        return Err(Error::Msg(
            "expected key(s) not found in dictionary".to_string(),
        ));
    };
    v.as_int()
        .ok_or_else(|| Error::Msg(format!("expected integer but got \"{}\"", v.as_str())))
}

/// `::tcl::clock::GetJulianDayFromEraYearMonthDay dict changeover` —
/// era/year/month/dayOfMonth → +julianDay 字典（copy-on-write）。
fn clock_jd_monthday_cmd(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 4 {
        return Err(Error::wrong_args_with_usage(
            clock_helper_head(args),
            4,
            args.len(),
            "dict changeover",
        ));
    }
    let dict = args[2].clone();
    let bce = clock_fetch_era(interp, &dict)?;
    let mut f = ClockDateFields {
        bce,
        year: clock_fetch_int(interp, &dict, "year")?,
        month: clock_fetch_int(interp, &dict, "month")?,
        day_of_month: clock_fetch_int(interp, &dict, "dayOfMonth")?,
        ..Default::default()
    };
    let changeover = args[3]
        .as_int()
        .ok_or_else(|| Error::Msg(format!("expected integer but got \"{}\"", args[3].as_str())))?;
    clock_jd_from_monthday(&mut f, changeover);
    // 字典展开走 Tcl 列表形（k v k v …）——dict 内建的同源展开序。
    let mut flat = dict
        .as_list_strict()
        .map(|l| l.into_iter().map(Value::from).collect::<Vec<_>>())
        .unwrap_or_default();
    flat.push(Value::from_str("julianDay"));
    flat.push(Value::from_int(f.julian_day));
    let _ = interp;
    Ok(Value::from_list(&flat))
}

/// `::tcl::clock::GetJulianDayFromEraYearWeekDay dict changeover` —
/// era/iso8601Year/iso8601Week/dayOfWeek → +julianDay 字典。
fn clock_jd_weekday_cmd(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 4 {
        return Err(Error::wrong_args_with_usage(
            clock_helper_head(args),
            4,
            args.len(),
            "dict changeover",
        ));
    }
    let dict = args[2].clone();
    let bce = clock_fetch_era(interp, &dict)?;
    let mut f = ClockDateFields {
        bce,
        iso8601_year: clock_fetch_int(interp, &dict, "iso8601Year")?,
        iso8601_week: clock_fetch_int(interp, &dict, "iso8601Week")?,
        day_of_week: clock_fetch_int(interp, &dict, "dayOfWeek")?,
        ..Default::default()
    };
    let changeover = args[3]
        .as_int()
        .ok_or_else(|| Error::Msg(format!("expected integer but got \"{}\"", args[3].as_str())))?;
    clock_jd_from_weekday(&mut f, changeover);
    let mut flat = dict
        .as_list_strict()
        .map(|l| l.into_iter().map(Value::from).collect::<Vec<_>>())
        .unwrap_or_default();
    flat.push(Value::from_str("julianDay"));
    flat.push(Value::from_int(f.julian_day));
    let _ = interp;
    Ok(Value::from_list(&flat))
}

/// `::tcl::clock::catch script ?resultVarName? ?optionVarName?` —
/// TclSafeCatchCmd：与顶层 catch 同语义（安全 interp 同款），委托
/// cmd_catch（usage 嵌调用名）。
fn clock_catch(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let mut a: Vec<Value> = Vec::with_capacity(args.len());
    a.push(Value::from_str(&clock_helper_head(args)));
    a.extend(args[2..].iter().cloned());
    crate::interp::commands::control::cmd_catch(interp, &a)
}

/// helper 臂的 usage 头：split 调用名（::tcl::clock::<sub>）原样，
/// 顶层 = 「调用名 子命令」（objv 重写形）。
fn clock_helper_head(args: &[Value]) -> String {
    let invoked = args[0].as_str();
    if invoked.contains("::clock::") {
        invoked.to_string()
    } else {
        format!("{} {}", invoked, args[1].as_str())
    }
}

// ── test-support 面由 test_support.rs 承载（feature flag 门控）──

// ── ::tcl::unsupported::clock::configure（9.1 tclClock.c
// ClockConfigureObjCmd 源移植面）─────────────────────────────────
// ARCH-TODO E3（2026-12-05）：此前 -validate 落进程级 static AtomicU8
// 且无读者；现在是 per-Interp 配置 + clock scan 的日期校验接入。

/// per-Interp clock 配置（tclClock.c ClockClientData 的脚本可见子集）。
/// 初始值 = ClockInitClientData（tclClock.c:225-268）逐项对齐。
#[derive(Debug, Clone)]
pub(crate) struct ClockConfig {
    /// defFlags & CLF_VALIDATE——oracle 初始 = **开**（tclClock.c:268
    /// `data->defFlags = CLF_VALIDATE`；oracle 实测 GET 初始 = 1）。
    pub validate: bool,
    /// defaultLocale（None → GET 回 "C" = LIT_C）。
    pub default_locale: Option<String>,
    /// currentLocale（None → GET 回空——oracle 实测同；oracle 全环境由
    /// clock.tcl 置 en_us，rtcl 环境无此初始化——环境面分歧，KNOWN-STUBS）。
    pub current_locale: Option<String>,
    pub year_century: i64,
    pub century_switch: i64,
    pub min_year: i64,
    pub max_year: i64,
    pub max_jdn: f64,
    pub system_tz: Option<String>,
    pub system_tz_epoch: u64,
    pub setup_tz: Option<String>,
    /// TZData 表缓存（键 = 时区名原样——clock.tcl SetupTimeZone 的
    /// TZData 键面；值 = {start offset name} 行表。:localtime 空表 =
    /// LocaltimeC 面）。
    pub tz_cache: std::collections::HashMap<String, TzRows>,
    /// locale 合并字典缓存（键 = 归一 locale——EnterLocale 返回面）。
    pub mc_cache: std::collections::HashMap<String, Value>,
    /// lastTZOffsCache + lastBase 束（tclClock.c 两槽换算缓存 + 基准
    /// 字段缓存——DST 歧义序列的字节级关键）。
    pub tz_state: TzState,
}

/// 扫描侧换算缓存束（两槽 lastTZOffsCache + lastBase）——
/// 扫描期间 mem::take/put。
#[derive(Debug, Clone, Default)]
pub(crate) struct TzState {
    pub slots: [TzCacheSlot; 2],
    pub last_base: Option<super::clock_date::TzStateLastBase>,
}

/// ClockLastTZOffs 对位（tclDate.h:302-313）。
#[derive(Debug, Clone, Default)]
pub(crate) struct TzCacheSlot {
    pub tz_key: Option<String>,
    pub changeover: i64,
    pub local_seconds: i64,
    pub ranges: (i64, i64),
    pub tz_offset: i64,
    pub tz_name: String,
}

impl Default for ClockConfig {
    fn default() -> Self {
        ClockConfig {
            validate: true,
            default_locale: None,
            current_locale: None,
            year_century: 2000,
            century_switch: 38,
            min_year: i32::MIN as i64,
            max_year: i32::MAX as i64,
            max_jdn: 5373484.499999994,
            system_tz: None,
            system_tz_epoch: 0,
            setup_tz: None,
            tz_cache: std::collections::HashMap::new(),
            mc_cache: std::collections::HashMap::new(),
            tz_state: TzState::default(),
        }
    }
}

/// ::tcl::unsupported::clock::configure ?option ?value??——tclClock.c
/// ClockConfigureObjCmd（:966-1156）忠实移植（ARCH-TODO E3）：
/// * 选项 = Tcl_GetIndexFromObj 唯一前缀命中；badOption + CLOCK EC。
/// * SET 形当**值是末参**时设结果为 GET 值（C 的 `i + 1 >= objc`）；
///   year-century/century-switch/min-year/max-year/max-jdn 的 SET 立即
///   设结果为所设值（C 的 `continue` 臂）——多选项时结果 = 最后一个
///   设结果者。
/// * GET 形：default-locale 空时回 "C"；current-locale/system-tz/
///   setup-tz 空时不设结果（回空）；validate 恒回 0/1；year 族恒回。
pub fn cmd_clock_configure(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let options = [
        "-default-locale",
        "-clear",
        "-current-locale",
        "-year-century",
        "-century-switch",
        "-min-year",
        "-max-year",
        "-max-jdn",
        "-validate",
        "-setup-tz",
        "-system-tz",
    ];
    let mut result: Option<Value> = None;
    let mut i = 1usize;
    while i < args.len() {
        let opt = args[i].as_str();
        // Tcl_GetIndexFromObj 同款：唯一前缀命中（clock-ivm.test 的
        // `-valid` ≡ -validate 缩写形）。
        let exact = options.iter().position(|o| *o == opt);
        let idx = match exact {
            Some(k) => k,
            None => {
                let hits: Vec<usize> = options
                    .iter()
                    .enumerate()
                    .filter(|(_, o)| o.starts_with(opt))
                    .map(|(k, _)| k)
                    .collect();
                match hits.as_slice() {
                    [one] => *one,
                    _ => {
                        super::clock_date::set_ec_elems(interp, &["CLOCK", "badOption", opt]);
                        // 选项列举末项 = ", or "（Tcl_GetIndexFromObj
                        // 的 PrintBadOption 形——oracle 实测逐字节）。
                        let n = options.len();
                        let mut listed = options[..n - 1].join(", ");
                        listed.push_str(", or ");
                        listed.push_str(options[n - 1]);
                        return Err(Error::runtime(
                            format!("bad option \"{}\": must be {}", opt, listed),
                            crate::error::ErrorCode::InvalidOp,
                        ));
                    }
                }
            }
        };
        i += 1;
        // C 索引语义：此处 i 指向值位（若有）。value_was_last = C 的
        // `i + 1 >= objc`（值是末参 → SET 后随 GET）。
        let has_value = i < args.len();
        let value_was_last = i + 1 >= args.len();
        match idx {
            0 => {
                // -default-locale
                if has_value {
                    interp.clock_cfg.default_locale = Some(args[i].as_str().to_string());
                    i += 1;
                }
                if !has_value || value_was_last {
                    result = Some(Value::from_str(
                        interp.clock_cfg.default_locale.as_deref().unwrap_or("C"),
                    ));
                }
            }
            1 => {
                // -clear：ClockConfigureClear（缓存清理面）——TZData 表
                // 缓存与 system/setup tz 复位（下一 format 重新走
                // GetSystemTimeZone/SetupTimeZone 钩子——clock.tcl
                // ClearCaches 的对位语义）。
                interp.clock_cfg.tz_cache.clear();
                interp.clock_cfg.mc_cache.clear();
                interp.clock_cfg.system_tz = None;
                interp.clock_cfg.setup_tz = None;
            }
            2 => {
                // -current-locale
                if has_value {
                    interp.clock_cfg.current_locale = Some(args[i].as_str().to_string());
                    i += 1;
                }
                if !has_value || value_was_last {
                    if let Some(loc) = interp.clock_cfg.current_locale.clone() {
                        result = Some(Value::from_str(&loc));
                    }
                }
            }
            3 => {
                // -year-century（C：SET 立即设结果为值，continue）
                if has_value {
                    let y = args[i].as_int().ok_or_else(|| {
                        Error::Msg(format!("expected integer but got \"{}\"", args[i].as_str()))
                    })?;
                    interp.clock_cfg.year_century = y;
                    result = Some(Value::from_int(y));
                    i += 1;
                } else {
                    result = Some(Value::from_int(interp.clock_cfg.year_century));
                }
            }
            4 => {
                // -century-switch（同 -year-century 形）
                if has_value {
                    let y = args[i].as_int().ok_or_else(|| {
                        Error::Msg(format!("expected integer but got \"{}\"", args[i].as_str()))
                    })?;
                    interp.clock_cfg.century_switch = y;
                    result = Some(Value::from_int(y));
                    i += 1;
                } else {
                    result = Some(Value::from_int(interp.clock_cfg.century_switch));
                }
            }
            5 => {
                // -min-year
                if has_value {
                    let y = args[i].as_int().ok_or_else(|| {
                        Error::Msg(format!("expected integer but got \"{}\"", args[i].as_str()))
                    })?;
                    interp.clock_cfg.min_year = y;
                    result = Some(Value::from_int(y));
                    i += 1;
                } else {
                    result = Some(Value::from_int(interp.clock_cfg.min_year));
                }
            }
            6 => {
                // -max-year
                if has_value {
                    let y = args[i].as_int().ok_or_else(|| {
                        Error::Msg(format!("expected integer but got \"{}\"", args[i].as_str()))
                    })?;
                    interp.clock_cfg.max_year = y;
                    result = Some(Value::from_int(y));
                    i += 1;
                } else {
                    result = Some(Value::from_int(interp.clock_cfg.max_year));
                }
            }
            7 => {
                // -max-jdn（double 存取闭环；扫描侧的 maxJDN 上限强制
                // 未移植——KNOWN-STUBS）
                if has_value {
                    let j = args[i].as_float().ok_or_else(|| {
                        Error::Msg(format!(
                            "expected floating-point number but got \"{}\"",
                            args[i].as_str()
                        ))
                    })?;
                    interp.clock_cfg.max_jdn = j;
                    result = Some(args[i].clone());
                    i += 1;
                } else {
                    result = Some(Value::from_float(interp.clock_cfg.max_jdn));
                }
            }
            8 => {
                // -validate（SET 落 GET——接 clock scan 的日期校验）
                if has_value {
                    let v = match args[i].as_str() {
                        "0" | "false" | "no" | "off" => false,
                        "1" | "true" | "yes" | "on" => true,
                        other => {
                            return Err(Error::Msg(format!(
                                "expected boolean value but got \"{}\"",
                                other
                            )));
                        }
                    };
                    interp.clock_cfg.validate = v;
                    i += 1;
                }
                if !has_value || value_was_last {
                    result = Some(Value::from_int(interp.clock_cfg.validate as i64));
                }
            }
            9 => {
                // -setup-tz（C：SET 立即回归一化 tz；rtcl 归一 = 恒等
                // ——tz 名册装载面未移植，KNOWN-STUBS）
                if has_value {
                    let tz = args[i].as_str().to_string();
                    interp.clock_cfg.setup_tz = Some(tz.clone());
                    result = Some(Value::from_str(&tz));
                    i += 1;
                } else if let Some(tz) = interp.clock_cfg.setup_tz.clone() {
                    result = Some(Value::from_str(&tz));
                }
            }
            _ => {
                // -system-tz（C：SET 存 + TZ epoch 失效面；GET 仅在席）
                if has_value {
                    interp.clock_cfg.system_tz = Some(args[i].as_str().to_string());
                    i += 1;
                }
                if !has_value || value_was_last {
                    if let Some(tz) = interp.clock_cfg.system_tz.clone() {
                        result = Some(Value::from_str(&tz));
                    }
                }
            }
        }
    }
    Ok(result.unwrap_or_else(Value::empty))
}
