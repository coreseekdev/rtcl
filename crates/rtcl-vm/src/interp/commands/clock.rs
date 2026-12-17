//! Clock commands: clock seconds/clicks/microseconds/milliseconds/format/scan/add.
//!
//! D-25（2026-11-06）：`clock add` 落地 + `-timezone` 解析（format/scan/add
//! 共用；unix 下经 libc TZ/localtime_r/mktime，zoneinfo 文件与 tclsh 同源
//! ——实测 tclsh 的 -timezone 输出与 `TZ=<zone> date` 逐字一致）。
//! 自由格式 `clock scan` 与格式扫描/校验由 `clock_date.rs` 的引擎实现。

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
/// 精确优先、否则唯一前缀命中；Err(true)=歧义，Err(false)=未命中。
fn find_option(options: &[&str], w: &str) -> std::result::Result<usize, bool> {
    if let Some(k) = options.iter().position(|o| *o == w) {
        return Ok(k);
    }
    let mut hits = options.iter().enumerate().filter(|(_, o)| o.starts_with(w));
    let first = hits.next().map(|(k, _)| k).ok_or(false)?;
    if hits.next().is_some() {
        return Err(true);
    }
    Ok(first)
}

fn clock_match_option(interp: &mut Interp, options: &[&str], w: &str, list: &str) -> Result<usize> {
    find_option(options, w).or_else(|_| Err(clock_bad_option_err(interp, w, list)))
}

#[allow(clippy::too_many_arguments)]
fn next_option<'a>(
    interp: &mut Interp,
    args: &'a [Value],
    i: usize,
    options: &[&str],
    seen: &mut [bool],
    list: &str,
    usage: &str,
    code: Option<&str>,
) -> Result<(usize, &'a str)> {
    let w = args[i].as_str();
    let oi = clock_match_option(interp, options, w, list)?;
    if seen[oi] {
        return Err(clock_bad_opt_dup(interp, w));
    }
    seen[oi] = true;
    if i + 1 >= args.len() {
        return Err(usage_err(interp, usage.to_string(), code));
    }
    Ok((oi, args[i + 1].as_str()))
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

fn now_secs_i64() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn gmt_zone_conflict(interp: &mut Interp) -> Error {
    set_error_code(interp, ec::CLOCK_GMTWITHTIMEZONE);
    Error::Msg("cannot use -gmt and -timezone in same call".to_string())
}

fn scan_result(
    interp: &mut Interp,
    r: std::result::Result<i64, super::clock_date::ScanEngineFail>,
) -> Result<Value> {
    match r {
        Ok(epoch) => Ok(Value::from_int(epoch)),
        Err(super::clock_date::ScanEngineFail::Propagate(e)) => Err(e),
        Err(super::clock_date::ScanEngineFail::TooLarge) => {
            super::clock_date::set_ec_elems(interp, &["CLOCK", "dateTooLarge"]);
            Err(Error::Msg(
                "integer value too large to represent".to_string(),
            ))
        }
        Err(super::clock_date::ScanEngineFail::Mismatch) => {
            super::clock_date::set_ec_elems(interp, &["CLOCK", "badInputString"]);
            Err(Error::Msg(
                "input string does not match supplied format".to_string(),
            ))
        }
    }
}

fn scan_opts(
    interp: &Interp,
    base_val: i64,
    validate_opt: Option<bool>,
) -> super::clock_date::ScanOpts {
    super::clock_date::ScanOpts {
        base_val,
        flags: if validate_opt.unwrap_or(interp.clock_cfg.validate) {
            super::clock_date::CLF_VALIDATE
        } else {
            0
        },
    }
}

fn push_fmt(out: &mut String, args: core::fmt::Arguments) {
    let _ = out.write_fmt(args);
}

fn hour12(h: u32) -> u32 {
    match h {
        0 => 12,
        13..=23 => h - 12,
        h => h,
    }
}

fn push_name(out: &mut String, custom: Option<&Vec<String>>, idx: usize, default: &str) {
    out.push_str(
        custom
            .and_then(|v| v.get(idx))
            .map(String::as_str)
            .unwrap_or(default),
    );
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
    const NS_EXTRA: [&str; 6] = [
        "getenv",
        "catch",
        "ConvertLocalToUTC",
        "GetDateFields",
        "GetJulianDayFromEraYearMonthDay",
        "GetJulianDayFromEraYearWeekDay",
    ];
    if ns_form && !CLOCK_ENSEMBLE_WORDS.contains(&subcmd) && !NS_EXTRA.contains(&subcmd) {
        return Err(Error::InvalidCommand {
            name: invoked.to_string(),
        });
    }
    let resolved = if ns_form {
        Some(subcmd)
    } else {
        resolve_subcommand(subcmd)
    };
    match resolved {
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
        Some("getenv") => clock_getenv(interp, args),
        Some("catch") => clock_catch(interp, args),
        Some("ConvertLocalToUTC") => clock_convert_local_to_utc(interp, args),
        Some("GetDateFields") => clock_get_date_fields(interp, args),
        Some("GetJulianDayFromEraYearMonthDay") => clock_jd_monthday_cmd(interp, args),
        Some("GetJulianDayFromEraYearWeekDay") => clock_jd_weekday_cmd(interp, args),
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
    find_option(&CLOCK_ENSEMBLE_WORDS, word)
        .ok()
        .map(|i| CLOCK_ENSEMBLE_WORDS[i])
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
    Ok(Value::from_int(now_secs_i64()))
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
        return Ok(now_secs_i64());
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
        let (oi, val) = next_option(
            interp,
            args,
            i,
            &FMT_OPTS,
            &mut seen,
            ": must be -format, -gmt, -locale, or -timezone",
            FORMAT_USAGE,
            Some("CLOCK wrongNumArgs"),
        )?;
        match FMT_OPTS[oi] {
            "-format" => format_str = val.to_string(),
            "-gmt" => use_gmt = expr_bool(interp, val)?,
            "-locale" => locale = Some(val.to_string()),
            _ => zone = Some(val.to_string()),
        }
        i += 2;
    }

    if use_gmt && zone.is_some() {
        return Err(gmt_zone_conflict(interp));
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
        let (oi, val) = next_option(
            interp,
            args,
            i,
            &SCAN_OPTS,
            &mut seen,
            ": must be -base, -format, -gmt, -locale, -timezone or -validate",
            SCAN_USAGE,
            Some("CLOCK wrongNumArgs"),
        )?;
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
        return Err(gmt_zone_conflict(interp));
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
        let opts = scan_opts(interp, base.unwrap_or_else(now_secs_i64), validate_opt);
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
        return scan_result(interp, r);
    }
    if locale.is_some() {
        set_error_code(interp, ec::CLOCK_FLAGWITHLEGACYFORMAT);
        return Err(Error::Msg(
            "legacy [clock scan] does not support -locale".to_string(),
        ));
    }

    // 自由格式（tclGetDate.y/tclDate.c 文法整 port——clock_date.rs）。
    let opts = scan_opts(interp, base.unwrap_or_else(now_secs_i64), validate_opt);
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
    scan_result(interp, r)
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
        return Err(gmt_zone_conflict(interp));
    }

    let (tzr, _tz_key) = tz_resolve(interp, gmt, zone.as_deref())?;
    let out = apply_add(clockval, &pairs, &tzr);
    Ok(Value::from_int(out))
}

/// add 单位词解析（ClockAddObjCmd 的 units 表——恰 9 词，Tcl_
/// GetIndexFromObj 唯一前缀匹配；"da"→days、单数经前缀命中——oracle
/// pfx-add 钉形 2026-12-09）。
fn clock_match_unit(unit: &str) -> std::result::Result<&'static str, bool> {
    const UNITS: [&str; 9] = [
        "years", "months", "week", "weeks", "days", "weekdays", "hours", "minutes", "seconds",
    ];
    find_option(&UNITS, unit).map(|i| UNITS[i])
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
                let dim = month_days(ny, nm, nm == 2 && calendar_jdn < GREGORIAN_CHANGE_JDN);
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

fn is_leap(y: i64) -> bool {
    y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}

fn month_days(y: i64, m: i64, julian: bool) -> i64 {
    const D: [i64; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let leap = if julian {
        y.rem_euclid(4) == 0
    } else {
        is_leap(y)
    };
    if m == 2 && leap {
        29
    } else {
        D[(m - 1).clamp(0, 11) as usize]
    }
}

fn civil_from_jdn(jdn: i64) -> (i64, i64, i64) {
    let mut f = ClockDateFields {
        julian_day: jdn,
        ..Default::default()
    };
    clock_gregorian_era_year_day(&mut f, GREGORIAN_CHANGE_JDN);
    clock_month_day(&mut f);
    (
        if f.bce { 1 - f.year } else { f.year },
        f.month,
        f.day_of_month,
    )
}

fn jdn_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let mut f = ClockDateFields {
        year: y,
        month: m,
        day_of_month: d,
        ..Default::default()
    };
    clock_jd_from_monthday(&mut f, GREGORIAN_CHANGE_JDN);
    f.julian_day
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

/// JDN of the Posix epoch day (1970-01-01).
pub(crate) const JDN_POSIX_EPOCH: i64 = 2440588;
/// 儒略/格里历分水岭（tclDate.h GREGORIAN_CHANGE_DATE = 2361222）。
pub(crate) const GREGORIAN_CHANGE_JDN: i64 = 2361222;

/// 日历字段 → epoch（表/localtime/UTC 三态；DST 由 libc 消解）。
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
    epoch_from_jdn(jdn_from_civil(y, mo, d), h, mi, s)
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

    let short_days = super::clock_date::DAYS_ABBREV_DEF;
    let full_days = super::clock_date::DAYS_FULL_DEF;
    let short_months = super::clock_date::MONTHS_ABBREV_DEF;
    let full_months = super::clock_date::MONTHS_FULL_DEF;

    while i < chars.len() {
        if chars[i] == '%' && i + 1 < chars.len() {
            i += 1;
            match chars[i] {
                'Y' => push_fmt(&mut result, format_args!("{:04}", dt.year)),
                'y' => push_fmt(&mut result, format_args!("{:02}", dt.year % 100)),
                'm' => push_fmt(&mut result, format_args!("{:02}", dt.month)),
                'd' => push_fmt(&mut result, format_args!("{:02}", dt.day)),
                'e' => push_fmt(&mut result, format_args!("{:>2}", dt.day)),
                'H' => push_fmt(&mut result, format_args!("{:02}", dt.hour)),
                'I' => push_fmt(&mut result, format_args!("{:02}", hour12(dt.hour))),
                'M' => push_fmt(&mut result, format_args!("{:02}", dt.minute)),
                'S' => push_fmt(&mut result, format_args!("{:02}", dt.second)),
                'p' => result.push_str(if dt.hour < 12 { "AM" } else { "PM" }),
                'P' => result.push_str(if dt.hour < 12 { "am" } else { "pm" }),
                // %a/%A/%b/%B = locale 名表（msgcat 链数据；缺表退英文
                // 根表——en 链 fallback 同形）。
                'a' => push_name(
                    &mut result,
                    ldata.and_then(|l| l.days_abbrev.as_ref()),
                    dt.wday as usize,
                    short_days[dt.wday as usize],
                ),
                'A' => push_name(
                    &mut result,
                    ldata.and_then(|l| l.days_full.as_ref()),
                    dt.wday as usize,
                    full_days[dt.wday as usize],
                ),
                'b' | 'h' => push_name(
                    &mut result,
                    ldata.and_then(|l| l.months_abbrev.as_ref()),
                    dt.month as usize - 1,
                    short_months[(dt.month - 1) as usize],
                ),
                'B' => push_name(
                    &mut result,
                    ldata.and_then(|l| l.months_full.as_ref()),
                    dt.month as usize - 1,
                    full_months[(dt.month - 1) as usize],
                ),
                // %E/%O locale 前缀（msgcat 数据——oracle C 引擎同构）。
                'E' => {
                    if i + 1 < chars.len() {
                        i += 1;
                        match chars[i] {
                            // %EC = 时代名（LOCALE_ERAS 行表——
                            // ClockFmtToken_LocaleERAYear 对位：era 命中 =
                            // 行名；无表/未命中 = 世纪两位）。
                            'C' => match ldata.and_then(|l| l.era_at(eff_epoch)) {
                                Some((name, _)) => result.push_str(&name),
                                None => push_fmt(
                                    &mut result,
                                    format_args!("{:02}", dt.year.div_euclid(100)),
                                ),
                            },
                            // %Ey = 时代内年（era 命中 = year - startYear，
                            // <100 走 LOCALE_NUMERALS、否则宽 2；无表 =
                            // 年两位）。
                            'y' => {
                                let sy = ldata.and_then(|l| l.era_at(eff_epoch)).map(|e| e.1);
                                let v =
                                    sy.map_or_else(|| dt.year.rem_euclid(100), |sy| dt.year - sy);
                                if sy.is_some() && (0..100).contains(&v) {
                                    let s = ldata
                                        .map(|l| l.o_num(v))
                                        .unwrap_or_else(|| format!("{:02}", v));
                                    result.push_str(&s);
                                } else {
                                    push_fmt(&mut result, format_args!("{:02}", v));
                                }
                            }
                            // %EJ/%Ej = 含分数儒略日（ClockFmtToken_
                            // JDN_Proc :2844 直译——整数部 + 当日秒折
                            // 8 位小数（尾零修剪）；.0/.5 特形；负 JD
                            // 的 -0.x 面同 C）。
                            'J' | 'j' => {
                                let offs = if chars[i] == 'J' { 0 } else { 43200 };
                                let mut int_jd = eff_epoch.div_euclid(86400) + JDN_POSIX_EPOCH;
                                let mut fract = eff_epoch.rem_euclid(86400) - offs;
                                if fract < 0 {
                                    int_jd -= 1;
                                    fract += 86400;
                                }
                                if fract != 0 && int_jd < 0 {
                                    int_jd += 1;
                                    if int_jd == 0 {
                                        result.push('-');
                                    }
                                    fract = 86400 - fract;
                                }
                                let frac_s = if fract == 0 {
                                    ".0".to_string()
                                } else if fract == 43200 {
                                    ".5".to_string()
                                } else {
                                    let f = ((fract as f64) * 1e8 / 86400.0 + 0.5) as i64;
                                    format!(".{}", format!("{:08}", f).trim_end_matches('0'))
                                };
                                push_fmt(&mut result, format_args!("{}{}", int_jd, frac_s));
                            }
                            // %EE = 时代词（ClockFmtToken_LocaleERA_Proc
                            // ——BCE/CE msgcat 键 + b.c.e./c.e./b.c./a.d.
                            // 常量池；BCE 位面）。
                            'E' => {
                                let bce = ldata.and_then(|l| l.bce.as_deref()).unwrap_or("B.C.E.");
                                let ce = ldata.and_then(|l| l.ce.as_deref()).unwrap_or("C.E.");
                                // BCE 面 = 公元前（CE 起点 -62135769600
                                // 之前——oracle 55.3/55.4 钉形；rtcl 的
                                // dt.year 恒 CE 正数年，负 epoch 由
                                // epoch_to_datetime 的儒略链分解出 year）。
                                let is_bce = eff_epoch < -62135769600i64;
                                result.push_str(if is_bce { bce } else { ce });
                            }
                            // %Es = localSeconds（本地名义秒——时区依赖）。
                            's' => push_fmt(&mut result, format_args!("{}", eff_epoch)),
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
                            'd' | 'e' => dt.day as i64,
                            'H' | 'k' => dt.hour as i64,
                            'I' | 'l' => hour12(dt.hour) as i64,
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
                'j' => push_fmt(&mut result, format_args!("{:03}", dt.yday + 1)),
                'w' => push_fmt(&mut result, format_args!("{}", dt.wday)),
                // %u = ISO 星期（Mon=1..Sun=7）；%C = 世纪（{:02}，超出
                // 两位自然展开）；%G/%V = ISO 年/周（oracle ancient 钉形
                // 1582-41-6 / 314912-04-7）。
                'u' => push_fmt(&mut result, format_args!("{}", dt.iso_dow)),
                'C' => push_fmt(&mut result, format_args!("{:02}", dt.year.div_euclid(100))),
                'G' => push_fmt(&mut result, format_args!("{:04}", dt.iso_year)),
                // %g = ISO 年两位（oracle clock-3.* 钉形 71/72）。
                'g' => push_fmt(
                    &mut result,
                    format_args!("{:02}", dt.iso_year.rem_euclid(100)),
                ),
                'V' => push_fmt(&mut result, format_args!("{:02}", dt.iso_week)),
                // %U/%W = 年内周数（周日/周一首日，首周前计 0）。
                'U' => push_fmt(
                    &mut result,
                    format_args!("{:02}", (dt.yday + 7 - dt.wday) / 7),
                ),
                'W' => {
                    let wm = (dt.wday + 6) % 7;
                    push_fmt(&mut result, format_args!("{:02}", (dt.yday + 7 - wm) / 7));
                }
                // %N = 空格补宽月；%k = 空格补宽时；%l = 空格补宽 12 时。
                'N' => push_fmt(&mut result, format_args!("{:>2}", dt.month)),
                'k' => push_fmt(&mut result, format_args!("{:>2}", dt.hour)),
                'l' => push_fmt(&mut result, format_args!("{:>2}", hour12(dt.hour))),
                'Z' => result.push_str(&tz_name),
                'z' => result.push_str(&super::clock_date::format_numeric_tz(tz_off as i32 as i64)),
                // %Q = Stardate（ClockFmtToken_StarDate_Proc 直译）：
                // "Stardate " + (year-RODDENBERRY 宽 2) + fractYear
                // 宽 3 + '.' + secondOfDay/8640 宽 1。
                'Q' => {
                    let leap = if is_leap(dt.year) { 366i64 } else { 365i64 };
                    let sod = dt.hour as i64 * 3600 + dt.minute as i64 * 60 + dt.second as i64;
                    let tenth = (sod / (SECONDS_PER_DAY / 10)).rem_euclid(10);
                    push_fmt(
                        &mut result,
                        format_args!(
                            "Stardate {:02}{:03}.{}",
                            dt.year - 1946,
                            1000 * dt.yday as i64 / leap,
                            tenth
                        ),
                    );
                }
                'n' => result.push('\n'),
                't' => result.push('\t'),
                '%' => result.push('%'),
                's' => push_fmt(&mut result, format_args!("{}", epoch)),
                // %J = 儒略日号（本地当日 00:00 的 JDN——
                // tclClockFmt.c 的 %J 面；宽 7 零补）。
                'J' => push_fmt(
                    &mut result,
                    format_args!("{:07}", eff_epoch.div_euclid(86400) + JDN_POSIX_EPOCH),
                ),
                'c' => push_fmt(
                    &mut result,
                    format_args!(
                        "{} {} {:>2} {:02}:{:02}:{:02} {:04}",
                        short_days[dt.wday as usize],
                        short_months[(dt.month - 1) as usize],
                        dt.day,
                        dt.hour,
                        dt.minute,
                        dt.second,
                        dt.year
                    ),
                ),
                'D' | 'x' => push_fmt(
                    &mut result,
                    format_args!("{:02}/{:02}/{:04}", dt.month, dt.day, dt.year),
                ),
                'X' | 'T' => push_fmt(
                    &mut result,
                    format_args!("{:02}:{:02}:{:02}", dt.hour, dt.minute, dt.second),
                ),
                'R' => push_fmt(&mut result, format_args!("{:02}:{:02}", dt.hour, dt.minute)),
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

fn clock_tz_rows(interp: &mut Interp, tz: &str) -> Result<TzRows> {
    let tz_var = format!("::tcl::clock::TZData({})", tz);
    // ClockGetTZData 读缺失透传 get_var 原生错形（E1 批修正：数组在
    // 席元素缺 = "no such element in array"、数组缺 = no such
    // variable——曾一律覆写 VarUndefined，与 oracle 实测 diverge）。
    let table_str = interp.get_var(&tz_var)?.as_str().to_string();
    clock_parse_tzdata(&table_str)
        .ok_or_else(|| Error::Msg("key \"localseconds\" not found in dictionary".to_string()))
}

fn clock_dict_int(args: &[Value], idx: usize) -> Result<i64> {
    args[idx].as_int().ok_or_else(|| {
        Error::Msg(format!(
            "expected integer but got \"{}\"",
            args[idx].as_str()
        ))
    })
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
    let seconds = clock_dict_int(args, 2)?;
    let tz = args[3].as_str().to_string();
    let changeover = clock_dict_int(args, 4)?;
    let rows = clock_tz_rows(interp, &tz)?;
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
    let changeover = clock_dict_int(args, 4)?;
    let _ = changeover;
    let tz = args[3].as_str().to_string();
    // ClockGetTZData → TZData(tz)：缺失 = get_var 原生错形透传（oracle
    // 逐字节同形）。
    let rows = clock_tz_rows(interp, &tz)?;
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
fn clock_jd_cmd_prepare(interp: &mut Interp, args: &[Value]) -> Result<(Value, bool)> {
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
    Ok((dict, bce))
}

fn clock_jd_cmd_result(dict: &Value, julian_day: i64) -> Value {
    // 字典展开走 Tcl 列表形（k v k v …）——dict 内建的同源展开序。
    let mut flat = dict
        .as_list_strict()
        .map(|l| l.into_iter().map(Value::from).collect::<Vec<_>>())
        .unwrap_or_default();
    flat.push(Value::from_str("julianDay"));
    flat.push(Value::from_int(julian_day));
    Value::from_list(&flat)
}

fn clock_jd_monthday_cmd(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let (dict, bce) = clock_jd_cmd_prepare(interp, args)?;
    let mut f = ClockDateFields {
        bce,
        year: clock_fetch_int(interp, &dict, "year")?,
        month: clock_fetch_int(interp, &dict, "month")?,
        day_of_month: clock_fetch_int(interp, &dict, "dayOfMonth")?,
        ..Default::default()
    };
    let changeover = clock_dict_int(args, 3)?;
    clock_jd_from_monthday(&mut f, changeover);
    Ok(clock_jd_cmd_result(&dict, f.julian_day))
}

/// `::tcl::clock::GetJulianDayFromEraYearWeekDay dict changeover` —
/// era/iso8601Year/iso8601Week/dayOfWeek → +julianDay 字典。
fn clock_jd_weekday_cmd(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let (dict, bce) = clock_jd_cmd_prepare(interp, args)?;
    let mut f = ClockDateFields {
        bce,
        iso8601_year: clock_fetch_int(interp, &dict, "iso8601Year")?,
        iso8601_week: clock_fetch_int(interp, &dict, "iso8601Week")?,
        day_of_week: clock_fetch_int(interp, &dict, "dayOfWeek")?,
        ..Default::default()
    };
    let changeover = clock_dict_int(args, 3)?;
    clock_jd_from_weekday(&mut f, changeover);
    Ok(clock_jd_cmd_result(&dict, f.julian_day))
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
fn cfg_str_set(cfg: &mut ClockConfig, idx: usize, val: &str) {
    match idx {
        0 => cfg.default_locale = Some(val.to_string()),
        2 => cfg.current_locale = Some(val.to_string()),
        9 => cfg.setup_tz = Some(val.to_string()),
        _ => cfg.system_tz = Some(val.to_string()),
    }
}

fn cfg_str_get(cfg: &ClockConfig, idx: usize) -> Option<String> {
    match idx {
        0 => Some(cfg.default_locale.as_deref().unwrap_or("C").to_string()),
        2 => cfg.current_locale.clone(),
        9 => cfg.setup_tz.clone(),
        _ => cfg.system_tz.clone(),
    }
}

fn cfg_int_set(cfg: &mut ClockConfig, idx: usize, val: i64) {
    match idx {
        3 => cfg.year_century = val,
        4 => cfg.century_switch = val,
        5 => cfg.min_year = val,
        _ => cfg.max_year = val,
    }
}

fn cfg_int_get(cfg: &ClockConfig, idx: usize) -> i64 {
    match idx {
        3 => cfg.year_century,
        4 => cfg.century_switch,
        5 => cfg.min_year,
        _ => cfg.max_year,
    }
}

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
        let idx = find_option(&options, opt).map_err(|_| {
            super::clock_date::set_ec_elems(interp, &["CLOCK", "badOption", opt]);
            let n = options.len();
            let listed = format!("{}, or {}", options[..n - 1].join(", "), options[n - 1]);
            Error::runtime(
                format!("bad option \"{}\": must be {}", opt, listed),
                crate::error::ErrorCode::InvalidOp,
            )
        })?;
        i += 1;
        // C 索引语义：此处 i 指向值位（若有）。value_was_last = C 的
        // `i + 1 >= objc`（值是末参 → SET 后随 GET）。
        let has_value = i < args.len();
        let value_was_last = i + 1 >= args.len();
        match idx {
            0 | 2 | 9 | 10 => {
                if has_value {
                    cfg_str_set(&mut interp.clock_cfg, idx, args[i].as_str());
                    i += 1;
                }
                if idx == 9 && has_value {
                    result = Some(Value::from_str(args[i - 1].as_str()));
                } else if !has_value || value_was_last {
                    if let Some(v) = cfg_str_get(&interp.clock_cfg, idx) {
                        result = Some(Value::from_str(&v));
                    }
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
            3..=6 => {
                if has_value {
                    let s = args[i].as_str();
                    let y = args[i]
                        .as_int()
                        .ok_or_else(|| Error::Msg(format!("expected integer but got \"{}\"", s)))?;
                    cfg_int_set(&mut interp.clock_cfg, idx, y);
                    result = Some(Value::from_int(y));
                    i += 1;
                } else {
                    result = Some(Value::from_int(cfg_int_get(&interp.clock_cfg, idx)));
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
            _ => {}
        }
    }
    Ok(result.unwrap_or_else(Value::empty))
}
