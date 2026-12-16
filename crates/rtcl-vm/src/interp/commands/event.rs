//! Event loop commands: after, vwait, update.
//!
//! Implements the jimtcl event loop model:
//! - `after ms` — synchronous sleep
//! - `after ms script` — schedule a timed event
//! - `after idle script` — schedule an idle event (fires on next `update`/`vwait`)
//! - `after cancel id|script` — cancel a scheduled event
//! - `after info ?id?` — list or query scheduled events
//! - `vwait varName` — enter event loop until variable changes
//! - `update ?idletasks?` — process pending events
//!
//! Timing goes through the host clock ([`crate::host::HostClock`]): native
//! builds sleep for real; hosts that cannot block (browser Worker) reject
//! `after ms` and `vwait`'s blocking-wait branch with a Tcl error, steering
//! scripts to the event-driven `after ms script` form (docs/UI-DSL.md §4).

use crate::error::{Error, ErrorCode, Result};
use crate::interp::error_code as ec;
use crate::interp::Interp;
use crate::value::Value;

/// Current monotonic time in milliseconds, from the host clock.
/// X13/timer-1.1.2（oracle 钟源律）：`timer at` 绝对时间的 epoch µs
/// 现值。`clock` 特性缺席的构建（no-default-features/wasm 门）无 clock
/// 模块——单调钟毫秒换算兜底（量纲一致性以 at 形调用面为准；特性面
/// 行为只在全特性构建验证）。
/// X13 溢出界比较基（clock 特性缺席的构建 = 0——界判退化为旧口径，
/// 特性面只在全特性构建验证）。
fn monotonic_base_us() -> i64 {
    #[cfg(feature = "clock")]
    {
        super::clock::monotonic_us()
    }
    #[cfg(not(feature = "clock"))]
    {
        0
    }
}

/// epoch 毫秒现值（`clock milliseconds` 同源——interp limit 时限域的
/// now；γ2 批）。
pub(crate) fn now_epoch_ms_pub() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn epoch_microseconds(interp: &Interp) -> u64 {
    #[cfg(feature = "clock")]
    {
        match crate::interp::commands::clock::clock_microseconds() {
            Ok(v) => v
                .as_int()
                .map(|i| i.max(0) as u64)
                .unwrap_or_else(|| (now_ms(interp) as u64).saturating_mul(1_000)),
            Err(_) => (now_ms(interp) as u64).saturating_mul(1_000),
        }
    }
    #[cfg(not(feature = "clock"))]
    {
        let _ = interp;
        (now_ms(interp) as u64).saturating_mul(1_000)
    }
}

fn now_ms(interp: &Interp) -> u64 {
    interp.host.clock.now_ms() as u64
}

// ---------- fileevent ----------

/// `fileevent channelId readable|writable ?script?`
///
/// tclsh 兼容的命令面：校验通道方向、保存/查询处理器脚本。socket 通道
/// 由事件泵派发（sockev 批）；reflected 通道在注册/注销时回灌 handler
/// 的 `watch` 方法，事件由 handler 的 `chan postevent` **同步**派发
/// （task/reflected）。方向错误/未知通道的错误形与 tclsh 一致
///（TCL LOOKUP CHANNEL / TCL LOOKUP INDEX {event name}）。
#[cfg(feature = "io")]
fn resolve_event_prefix(event: &str) -> std::result::Result<&'static str, ()> {
    super::chan_io::resolve_prefix(&["readable", "writable"], event)
}

#[cfg(not(feature = "io"))]
fn resolve_event_prefix(event: &str) -> std::result::Result<&'static str, ()> {
    let table = ["readable", "writable"];
    if let Some(t) = table.iter().find(|t| **t == event) {
        return Ok(t);
    }
    let mut found: Option<&'static str> = None;
    for t in table {
        if t.starts_with(event) {
            if found.is_some() {
                return Err(());
            }
            found = Some(t);
        }
    }
    found.ok_or(())
}

pub fn cmd_fileevent(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 3 || args.len() > 4 {
        return Err(Error::wrong_args_with_usage(
            "fileevent",
            3,
            args.len(),
            "channel event ?script?",
        ));
    }
    let event = args[2].as_str();
    // oracle Tcl_FileEventObjCmd 律：Tcl_GetIndexFromObj flags=0 = **唯
    // 一前缀匹配**——`fileevent $f read`（io-53.4 体）命中 readable；
    // 歧义/未命中报 `bad event name ...: must be readable or writable`。
    // 事件名解析**先于**通道查证（io-41.5：`fileevent gorp who-knows`
    // 报 bad event name 而非 can not find channel）。
    let resolved = match resolve_event_prefix(event) {
        Ok(m) => m,
        Err(()) => {
            super::list::set_error_code(interp, &ec::lookup_index_event_name(&event));
            return Err(Error::Msg(format!(
                "bad event name \"{}\": must be readable or writable",
                event
            )));
        }
    };
    let chan_id = args[1].as_str();
    if !interp.channels.contains(chan_id) {
        return Err(super::chan_not_found(interp, chan_id));
    }
    let (readable, writable) = {
        let ch = interp.channels.get(chan_id).unwrap();
        (ch.is_readable(), ch.is_writable())
    };
    match resolved {
        "readable" => {
            if !readable {
                super::list::set_error_code(interp, ec::NONE);
                return Err(Error::runtime(
                    "channel is not readable",
                    crate::error::ErrorCode::Generic,
                ));
            }
            // reflected 侧账务（watch 回灌 + LIFO 序号；io 面）。
            #[cfg(feature = "io")]
            let old_mask = super::chan_io::reflected_interest_mask(interp, chan_id);
            let result = {
                // X13：处理器 = per-表项态（handlers map，不随共享本体走
                // ——`interp share` 后各 interp 独立注册，oracle 钉形）。
                let h = interp.channels.handlers_entry_mut(chan_id);
                if args.len() == 4 {
                    h.read = args[3].as_str().to_string();
                    Ok(Value::empty())
                } else {
                    Ok(Value::from_str(&h.read))
                }
            };
            #[cfg(feature = "io")]
            if args.len() == 4 {
                super::chan_io::reflected_event_registered(interp, chan_id, 1, old_mask);
            }
            result
        }
        "writable" => {
            if !writable {
                super::list::set_error_code(interp, ec::NONE);
                return Err(Error::runtime(
                    "channel is not writable",
                    crate::error::ErrorCode::Generic,
                ));
            }
            #[cfg(feature = "io")]
            let old_mask = super::chan_io::reflected_interest_mask(interp, chan_id);
            let result = {
                let h = interp.channels.handlers_entry_mut(chan_id);
                if args.len() == 4 {
                    h.write = args[3].as_str().to_string();
                    Ok(Value::empty())
                } else {
                    Ok(Value::from_str(&h.write))
                }
            };
            #[cfg(feature = "io")]
            if args.len() == 4 {
                super::chan_io::reflected_event_registered(interp, chan_id, 2, old_mask);
            }
            result
        }
        other => {
            super::list::set_error_code(interp, &ec::lookup_index_event_name(&other));
            Err(Error::Msg(format!(
                "bad event name \"{}\": must be readable or writable",
                other
            )))
        }
    }
}

// ---------- after ----------

/// vwait 的可等面（无 net 退化构建）：本 interp 或全树任一子 interp 有
/// 挂起的通道处理器（X13：处理器面随 interp 树全收——事件面是进程级）。
#[cfg(not(all(feature = "net", unix)))]
fn tree_has_pending_handlers(interp: &Interp) -> bool {
    interp.channels.has_pending_file_handlers()
        || interp
            .sub
            .child_interps
            .values()
            .flatten()
            .any(|child| tree_has_pending_handlers(child))
}

/// vwait 的可等面（net+unix）：本 interp 或全树任一子 interp 有 socket
/// 等待面或挂起的通道处理器。事件面是进程级（tcl notifier 全局），
/// 子 interp 的通道同样占睡眠面。
#[cfg(all(feature = "net", unix))]
fn tree_watchable(interp: &mut Interp) -> bool {
    if interp.channels.has_watchable_sockets() || interp.channels.has_pending_file_handlers() {
        return true;
    }
    interp
        .sub
        .child_interps
        .values_mut()
        .flatten()
        .any(|child| tree_watchable(child))
}

/// `after ms ?script ...?`
pub fn cmd_after(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        // X13/timer-6.1（oracle 钉形）：usage = "option ?arg ...?"
        //（渲染 = 头 + usage——usage 含命令名会双重 "after after"）。
        return Err(Error::wrong_args_with_usage(
            "after",
            2,
            args.len(),
            "option ?arg ...?",
        ));
    }

    let sub = args[1].as_str();

    match sub {
        "cancel" => after_cancel(interp, args),
        "info" => after_info(interp, args),
        "idle" => after_idle(interp, args),
        _ => {
            // X13/timer-11.1/11.2（oracle 宽整数律，2026-12-07）：ms 解析
            // = **整数全形**（0x 十六进制、负数——tclsh Bug 1350291/93：
            // 0x100000001 超出 32 位照排、-1 负延迟即发（钳 0））；拒绝
            // 仅限非整数词。
            use crate::types::bignum::{parse_int, IntRep};
            let ms: u64 = match parse_int(sub) {
                Some(rep) => match rep {
                    IntRep::I64(i) => i.max(0) as u64,
                    IntRep::Big(_) => u64::MAX,
                },
                None => {
                    return Err(Error::runtime(
                        format!(
                            "bad argument \"{}\": must be cancel, idle, info, or an integer",
                            sub
                        ),
                        ErrorCode::Generic,
                    ))
                }
            };

            // X13/timer-12.8/12.9（oracle 溢出律 2026-12-08）：µs 内部域
            // 溢出 = "time too far away" + TCL TIME OVERFLOW——比较基 =
            // **单调钟 µs**（clock monotonic 同源；tclTimer 内部比较的
            // 钟源，12.9 注「内部比较只到秒级」）；ms 域加法不溢，µs 域
            // 才溢；i128 宽化判（release 回绕曾吞检）。
            if (monotonic_base_us() as i128) + (ms as i128).saturating_mul(1000) > i64::MAX as i128
            {
                super::list::set_error_code(interp, ec::TCL_TIME_OVERFLOW);
                return Err(Error::runtime("time too far away", ErrorCode::Generic));
            }
            if args.len() == 2 {
                // after ms — synchronous sleep. Hosts that cannot block
                // (browser Worker) reject it; there one must use the
                // event-driven `after ms script` form instead.
                //
                // interp limit 截睡（oracle tclTimer.c 阻塞 wait 的
                // limitDiff 律，γ2 批 34.9/34.10）：时限到点即断——
                // 回调可续期（续期按新 moment 继续睡），仍超抛
                // "time limit exceeded"（Tcl_LimitCheck 的错误原样上抛）。
                let mut remaining = ms;
                loop {
                    let limit_on = interp.resource_limits.active & 2 != 0;
                    let slice = if limit_on {
                        let now = now_epoch_ms_pub();
                        let until_dl = interp.resource_limits.time_moment_ms.saturating_sub(now);
                        remaining.min(until_dl)
                    } else {
                        remaining
                    };
                    if slice > 0 {
                        interp.host.clock.sleep_ms(slice).map_err(|e| {
                            Error::runtime(format!("after: {e}"), ErrorCode::Generic)
                        })?;
                        remaining -= slice;
                    }
                    if limit_on {
                        let now2 = now_epoch_ms_pub();
                        if interp.resource_limits.time_moment_ms <= now2 {
                            interp.resource_limit_check_direct()?;
                        }
                    }
                    if remaining == 0 {
                        break;
                    }
                }
                Ok(Value::empty())
            } else {
                // after ms script ?script ...? — schedule timed event
                let script = if args.len() == 3 {
                    args[2].as_str().to_string()
                } else {
                    // Concatenate remaining args
                    args[2..]
                        .iter()
                        .map(|v| v.as_str())
                        .collect::<Vec<_>>()
                        .join(" ")
                };
                let id = schedule_event(interp, ms, script, false);
                Ok(Value::from_str(&format!("after#{}", id)))
            }
        }
    }
}

fn schedule_event(interp: &mut Interp, delay_ms: u64, script: String, is_idle: bool) -> u64 {
    schedule_event_info(interp, delay_ms, script, is_idle, 0, 0)
}

/// X13/timer-14.x：带信息域的排程（timer in = monotonic 绝对 µs、
/// timer at = wallclock 绝对 µs——info 细节 3 元形的来源）。
/// E 批：落**线程级**队列，所有者 = 本 interp（AfterAssocData 律）。
fn schedule_event_info(
    interp: &mut Interp,
    delay_ms: u64,
    script: String,
    is_idle: bool,
    info_domain: u8,
    info_abs_us: i64,
) -> u64 {
    crate::interp::eventloop::schedule_event(
        interp,
        delay_ms,
        script,
        is_idle,
        info_domain,
        info_abs_us,
        crate::interp::eventloop::EventKind::After,
    )
}

fn after_idle(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 3 {
        // X13/timer-6.16（oracle 钉形）：usage 无命令名（渲染头补）。
        return Err(Error::wrong_args_with_usage(
            "after",
            3,
            args.len(),
            "idle script ?script ...?",
        ));
    }
    let script = if args.len() == 3 {
        args[2].as_str().to_string()
    } else {
        args[2..]
            .iter()
            .map(|v| v.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let id = schedule_event(interp, 0, script, true);
    Ok(Value::from_str(&format!("after#{}", id)))
}

fn after_cancel(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 3 {
        // X13/timer-6.6（oracle 钉形）：usage 无命令名（渲染头 = "after"
        //）+ 尾 = id|script ?script?（原 "after cancel id|command" 双重
        // after + 旧尾）。
        return Err(Error::wrong_args_with_usage(
            "after",
            3,
            args.len(),
            "cancel id|script ?script?",
        ));
    }
    let target = args[2].as_str();

    // Try matching as "after#N"
    // E 批：摘除走线程级队列的**本 interp 登记**视图（assocPtr 律；
    // 队列 + 泵批双侧——timer-3.3 钉形保持）。
    if let Some(id_str) = target.strip_prefix("after#") {
        if let Ok(id) = id_str.parse::<u64>() {
            crate::interp::eventloop::cancel_by_id(interp, id);
            return Ok(Value::empty());
        }
    }

    // Otherwise match by script text (concatenate remaining args if needed)
    let script = if args.len() == 3 {
        target.to_string()
    } else {
        args[2..]
            .iter()
            .map(|v| v.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    };
    // X13/timer-6.15（oracle 钉形 2026-12-07）：cancel-by-script =
    // **interp 本地**（父层 cancel 不删子 interp 的事件——6.15 的
    // b-after 在子 x 照跑，oracle {before b-after} 钉形）。线程级队列
    // 按 owner 过滤即此律。
    crate::interp::eventloop::cancel_by_script(interp, &script);
    Ok(Value::empty())
}

fn after_info(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() > 3 {
        // X13/timer-6.20（oracle 钉形）：usage 无命令名。
        return Err(Error::wrong_args_with_usage(
            "after",
            2,
            args.len(),
            "info ?id?",
        ));
    }

    if args.len() == 2 {
        // List all pending event IDs（队列 + 泵批在途——快照趟内批中未
        // 触发者 tclsh 同样在列，oracle 8.3/8.4 钉形）。E 批：本 interp
        // 登记视图（线程级队列按 owner 过滤——assocPtr 律）。
        let ids: Vec<String> = crate::interp::eventloop::info_ids(interp)
            .into_iter()
            .map(|id| format!("after#{}", id))
            .collect();
        return Ok(Value::from_str(&ids.join(" ")));
    }

    // Query specific event
    let target = args[2].as_str();
    let id = target
        .strip_prefix("after#")
        .and_then(|s| s.parse::<u64>().ok())
        .ok_or_else(|| {
            super::list::set_error_code(interp, &ec::lookup_event(&target));
            Error::runtime(
                format!("event \"{}\" doesn't exist", target),
                ErrorCode::NotFound,
            )
        })?;

    let ev = crate::interp::eventloop::info_lookup(interp, id);
    let Some((script, is_idle, info_domain, info_abs_us)) = ev else {
        super::list::set_error_code(interp, &ec::lookup_event(&target));
        return Err(Error::runtime(
            format!("event \"{}\" doesn't exist", target),
            ErrorCode::NotFound,
        ));
    };

    // X13/timer-14.x（oracle info 细节形 2026-12-08）：域 0 = after 形
    // {script timer|idle}；域 1/2 = 3 元 {script monotonic|wallclock
    // 绝对µs}。脚本经列表词括（6.22/8.3 D1 钉形——含空格脚本不裂元）。
    Ok(Value::from_str(&match info_domain {
        1 => format!(
            "{} monotonic {}",
            crate::value::tcl_quote(&script),
            info_abs_us
        ),
        2 => format!(
            "{} wallclock {}",
            crate::value::tcl_quote(&script),
            info_abs_us
        ),
        _ => {
            let kind = if is_idle { "idle" } else { "timer" };
            format!("{} {}", crate::value::tcl_quote(&script), kind)
        }
    }))
}

// ---------- vwait ----------

/// `vwait varName`
///
/// Enter the event loop and process events until the named variable is
/// modified (set or unset).
pub fn cmd_vwait(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // tclEvent.c VwaitObjCmd（1562-1571）：objc==2 且词非 `--` = legacy
    // 单变量形；其余走选项窗口（非 `-` 词 break），余词全部作为变量名
    // trace（1718-1730）。零变量（objc==1 或全选项）：1760-1768——
    // numItems==0 && timeout==0 → any=1/DONT_WAIT = 单轮 update 语义，
    // 立即返回空（f2/X15 普查钉形：`vwait` 成功）。
    let legacy = args.len() == 2 && args[1].as_str() != "--";
    let varnames: Vec<String> = if legacy {
        vec![args[1].as_str().to_string()]
    } else {
        // 选项窗口（仅语义面用到的面：非 - 词 break，余词=变量名）。
        // rtcl 事件泵暂无 -timeout/-readable 等通道面——这些词按 oracle
        // 的选项表判读，未知选项按变量名路径走（oracle 同样把带 - 的
        // 未知词当变量 trace 挂——`vwait -gorp` 挂等 -gorp 变量）。
        let mut i = 1usize;
        let mut out = Vec::new();
        while i < args.len() {
            if args[i].as_str().starts_with('-') && args[i].as_str() != "--" {
                // 已知选项词（oracle vWaitOptionStrings）按序消费其参数，
                // 保变量窗口对齐；无参数面落当前 rtcl 语义（忽略）。
                match args[i].as_str() {
                    "-timeout" | "-variable" | "-readable" | "-writable" => i += 2,
                    "-all" | "-extended" | "-nofileevents" | "-noidleevents" | "-notimerevents"
                    | "-nowindowevents" | "--" => i += 1,
                    _ => {
                        out.push(args[i].as_str().to_string());
                        i += 1;
                    }
                }
            } else {
                if args[i].as_str() == "--" {
                    i += 1;
                }
                break;
            }
        }
        for v in &args[i.min(args.len())..] {
            out.push(v.as_str().to_string());
        }
        out
    };
    if varnames.is_empty() {
        // update 等价：单轮非阻塞泵。
        let _ = process_events(interp, false, None, false)?;
        if let Some(code) = interp.pending_exit.take() {
            return Err(Error::exit(Some(code)));
        }
        return Ok(Value::empty());
    }
    // tclEvent.c VwaitObjCmd：Tcl_TraceVar2(..., TCL_GLOBAL_ONLY)——
    // vwait 的变量**恒在全局命名空间**解析（裸名 = ::v，`ns::v` =
    // ::ns::v）。ns-eval 语境里裸 `vwait v` 盯 ::v，而 `after 100 set v 1`
    // 的回调亦在全局求值写 ::v（io-29.31 的 vwait 永等根因）。
    //
    // tclsh vwait = **写 trace** 律：事件写入即置旗——值轮询漏同值
    // 重写（timer-1.1.2 钉形）。**每次调用独占旗**（mark 前缀带调用
    // 序号）：嵌套 vwait（io-54.1/29.36.2 的 accept 内 vwait ::cli +
    // 外层 vwait ::done）各自只看自己的写；共用一旗会让任一变量的写
    // 唤醒所有等待者（tclsh 每 vwait 各挂各的 trace，done 各自独立）。
    // E 批：停止旗随队列走**线程级**（旗主 = 本 vwait 的 interp；
    // 嵌套保存/复原外层旗与 hit 位）。
    interp.bg_error_break = false;
    let (flag, saved_flag, saved_hit) = crate::interp::eventloop::stop_push(interp);
    if !interp.cmd.is_live("__rtcl_vwait_mark") {
        let _ = interp.eval("proc ::__rtcl_vwait_mark {flag args} {uplevel #0 [list set $flag 1]}");
    }
    let flagq = crate::value::tcl_quote(&flag);
    // 多变量（f2/X15 tclEvent.c:1718-1730）：每变量各挂同一 mark——
    // 任一写置共享旗。trace 脚本逐变量展开。
    let mut trace_script = format!("set {f} 0;", f = flagq);
    for vn in &varnames {
        let vq = crate::value::tcl_quote(vn);
        trace_script.push_str(&format!(
            "catch {{uplevel #0 [list trace remove variable {v} write [list ::__rtcl_vwait_mark {f}]]}}; uplevel #0 [list trace add variable {v} write [list ::__rtcl_vwait_mark {f}]];",
            v = vq,
            f = flagq
        ));
    }
    if let Err(e) = interp.eval(&trace_script) {
        let mut cleanup = String::new();
        for vn in &varnames {
            let vq = crate::value::tcl_quote(vn);
            cleanup.push_str(&format!(
                "catch {{uplevel #0 [list trace remove variable {v} write [list ::__rtcl_vwait_mark {f}]]}};",
                v = vq,
                f = flagq
            ));
        }
        let _ = interp.eval(&cleanup);
        crate::interp::eventloop::stop_restore(saved_flag, saved_hit);
        return Err(e);
    }

    let outcome = (|| -> Result<Value> {
        loop {
            // interp limit 到期轮（oracle tclEvent.c:1779 的 LimitExceeded
            // 面 + tclTimer timeEvent 唤醒律，γ2 批 34.8/34.13）：时间
            // limit 到点即查——handler 续期则清位续等；仍超置粘滞位，
            // vwait 以 "limit exceeded"（EC TCL EVENT LIMIT）断出。粘滞位
            // 在席（命令 limit 经事件分派 trips）同断。
            if (interp.resource_limits.active & 2 != 0
                && interp.resource_limits.time_moment_ms <= now_epoch_ms_pub())
                || interp.resource_limits_exceeded()
            {
                let _ = interp.resource_limit_check_direct();
                if interp.resource_limits_exceeded() {
                    super::list::set_error_code(interp, ec::TCL_EVENT_LIMIT);
                    interp.error_state.set_err_info(None);
                    interp.error_state.set_err_fresh(false);
                    return Err(Error::runtime("limit exceeded", ErrorCode::Generic));
                }
            }
            // Process at least one round of events（分派单点——线程级队列，
            // 全部 interp 的到期事件在各自所有者语境求值）
            let processed = process_events(interp, false, None, true)?;

            // X13/io.test：事件处理器内的 exit（cat 子进程：fileevent readable
            // → read EOF → close → exit 0）= 终止进程——pending_exit 在此上抛
            // （CLI decode_toplevel_flow → TopExit → process::exit）。跨
            // interp 事件的 exit 由 process_events 直接上抛（Error::exit）。
            if let Some(code) = interp.pending_exit.take() {
                return Err(Error::exit(Some(code)));
            }

            // Check the write flag (X15 trace 律——任意写即触发，含同值重写；
            // 绝对名——旗由 mark proc 写全局，见上)。E 批：旗随队列走线程级
            //（hit 位 + 旗主旗变量）。
            if crate::interp::eventloop::stop_fired(interp) {
                break;
            }

            // If no events were processed and variable hasn't changed, sleep briefly to avoid busy-wait
            if processed == 0 {
                // socket 面（侦听/处理器通道）可等 → 与 tclsh 同为"等事件"，
                // 不再 would-wait-forever（server sockets depend on the Tcl
                // event mechanism；tclsh vwait 无事件时也是无限等待）。
                // 挂 fileevent 处理器的文件/管道通道同样可等（X13/io.test cat
                // 子进程 2026-12-09：vwait forever + fileevent readable →
                // 处理器读 EOF → close → exit——oracle 同为无限等待面）。
                // X13：可等面 = 全树（子 interp 的处理器/通道同属进程事件
                // 面——io-29.35 的 update 泵全树同律）+ pending 后台拷贝
                // （io-53.3：拷贝期间源 fd 的 notifier 兴趣保持——数据到达
                // 即唤醒泵程续拷，would-wait-forever 不触发）。
                #[cfg(feature = "io")]
                let copy_pending = !interp.copy_jobs.is_empty();
                #[cfg(not(feature = "io"))]
                let copy_pending = false;
                #[cfg(all(feature = "net", unix))]
                let watchable = tree_watchable(interp) || copy_pending;
                #[cfg(not(all(feature = "net", unix)))]
                let watchable = tree_has_pending_handlers(interp) || copy_pending;
                #[cfg(all(feature = "net", unix, feature = "io"))]
                let copy_sources: Vec<crate::channel::ChannelId> =
                    interp.copy_jobs.iter().map(|j| j.from.clone()).collect();
                #[cfg(all(feature = "net", unix, not(feature = "io")))]
                let copy_sources: Vec<crate::channel::ChannelId> = Vec::new();
                // E 批：线程级队列——任一 interp 的在队可见事件都占等面
                //（oracle notifier 进程级：child 的计时器同样可能经 alias
                // 写本 vwait 的变量——跨 interp vwait 编排面）。
                if std::env::var_os("RTCL_EVDBG").is_some() {
                    eprintln!(
                        "EVDBG processed={} vis_any={} watchable={} next={:?}",
                        processed,
                        crate::interp::eventloop::has_visible_events_any(),
                        watchable,
                        crate::interp::eventloop::next_fire_ms(interp),
                    );
                }
                // interp limit 时限在席 = 一张在途事件（oracle timeEvent
                // timer 律）——would-wait-forever 不触发，等的是 deadline。
                let limit_pending = interp.resource_limits.active & 2 != 0;
                if !crate::interp::eventloop::has_visible_events_any()
                    && !watchable
                    && !limit_pending
                {
                    // No events pending at all — variable can only change if we break out
                    return Err(Error::runtime(
                        format!(
                            "can't wait for variable \"{}\": would wait forever",
                            varnames[0]
                        ),
                        ErrorCode::Generic,
                    ));
                }
                // Sleep until the next timed event or channel event（线程级
                // 队列的最早到期——oracle notifier maxBlockTime 律）。时限
                // 在席：睡眠截到 deadline（limitDiff 律——到点回轮检查）。
                let next_fire = crate::interp::eventloop::next_fire_ms(interp);
                let next_fire = if limit_pending {
                    let dl_delta = interp
                        .resource_limits
                        .time_moment_ms
                        .saturating_sub(now_epoch_ms_pub())
                        .max(1);
                    Some(match next_fire {
                        Some(d) => d.min(dl_delta),
                        None => dl_delta,
                    })
                } else {
                    next_fire
                };
                match next_fire {
                    Some(delta) => {
                        if delta > 0 {
                            // 有 socket 面时用 poll 睡眠：fd 事件即时唤醒
                            //（内核睡眠，非 busy-wait），计时器按时醒（超时
                            // 即回泵）。无 socket 面保持纯 sleep（poll 空集
                            // 不睡——会热旋）。
                            #[cfg(all(feature = "net", unix))]
                            if watchable {
                                let timeout = if delta > i32::MAX as u64 {
                                    i32::MAX
                                } else {
                                    delta as i32
                                };
                                let _ = interp
                                    .channels
                                    .poll_socket_watch_extra(timeout, &copy_sources);
                                continue;
                            }
                            // Blocking wait. Hosts that cannot sleep (browser
                            // Worker) reject this — waiting on external events
                            // there must be event-driven, not `vwait`-driven.
                            interp.host.clock.sleep_ms(delta).map_err(|e| {
                                Error::runtime(format!("vwait: {e}"), ErrorCode::Generic)
                            })?;
                        }
                    }
                    None => {
                        #[cfg(all(feature = "net", unix))]
                        if watchable {
                            // 无计时器、有 socket 面：idle 先泵（不空转），
                            // 然后阻塞 poll 等 socket 事件（tclsh vwait 无限
                            // 等待面；变量只能由事件改）。
                            if crate::interp::eventloop::has_idle_events_any() {
                                crate::interp::eventloop::process_events(
                                    interp, true, None, false,
                                )?;
                            } else {
                                let _ = interp.channels.poll_socket_watch_extra(-1, &copy_sources);
                            }
                            continue;
                        }
                        // Only idle events — process them
                        crate::interp::eventloop::process_events(interp, true, None, false)?;
                    }
                }
            }
        }
        Ok(Value::empty())
    })();
    let mut remove_script = String::new();
    for vn in &varnames {
        let vq = crate::value::tcl_quote(vn);
        remove_script.push_str(&format!(
            "catch {{uplevel #0 [list trace remove variable {v} write [list ::__rtcl_vwait_mark {f}]]}};",
            v = vq,
            f = flagq
        ));
    }
    let _ = interp.eval(&remove_script);
    crate::interp::eventloop::stop_restore(saved_flag, saved_hit);
    outcome
}

// ---------- update ----------

/// `update ?idletasks?`
///
/// Process pending events non-blocking.
pub fn cmd_update(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    #[cfg(feature = "exec")]
    interp.reap_background_children();
    interp.bg_error_break = false;
    if args.len() > 2 {
        return Err(Error::wrong_args_with_usage(
            "update",
            1,
            args.len(),
            "?idletasks?",
        ));
    }
    let idle_only = if args.len() >= 2 {
        let sub = args[1].as_str();
        if sub == "idletasks" {
            true
        } else {
            return Err(Error::runtime(
                format!("bad option \"{}\": must be idletasks", sub),
                ErrorCode::Generic,
            ));
        }
    } else {
        false
    };

    // Process all currently-ready events (non-blocking)
    // X13 电平泵（oracle 律 2026-12-09）：通道处理器按**就绪电平**触发
    // ——处理器保持注册且通道仍就绪时跨泵程再触发（io-29.35 的
    // {hello} EOF 单次 update 两钉形）；泵速由就绪消费自然收束
    //（消费型处理器耗尽即静默）。tcl 对常就绪不消费处理器同为热旋。
    loop {
        // E 批：子 interp 的 idle/timer 事件在线程级队列——分派单点把
        // 全部 interp 的到期事件派发回各自所有者语境求值（oracle 线程级
        // idle 链律——原「逐子 interp 泵送」循环退役）。
        let processed = process_events(interp, idle_only, None, false)?;
        if processed == 0 {
            break;
        }
        // X13/io.test：事件处理器内的 exit = 终止进程（tclsh 律）——
        // update 泵出场同样上抛 pending_exit（tclsh `update` 中段 exit
        // 即刻终止，脚本余段不再执行）。
        if let Some(code) = interp.pending_exit.take() {
            return Err(Error::exit(Some(code)));
        }
    }

    Ok(Value::empty())
}

// ---------- Host-facing event injection ----------

impl Interp {
    /// 外部事件入队（UI 事件、宿主回调）：作为立即触发的事件进入
    /// **线程级**事件队列（所有者 = 本 interp），由 `update`/`vwait`/
    /// [`Interp::pump_events`] 消费。
    pub fn post_event(&mut self, script: &str) {
        crate::interp::eventloop::schedule_event(
            self,
            0,
            script.to_string(),
            false,
            0,
            0,
            crate::interp::eventloop::EventKind::After,
        );
    }

    /// 泵入并执行所有就绪事件（含 [`Interp::post_event`] 注入的外部
    /// 事件）。与 `update` 不同：事件脚本的错误不静默，收集后一并
    /// 返回，供宿主（wasm 桥）把 UI 回调错误呈现到 shell。
    /// 返回错误消息列表（空 = 全部成功）。
    pub fn pump_events(&mut self) -> Vec<String> {
        self.pump_events_counted().1
    }

    /// Like [`Interp::pump_events`], also returning how many events fired.
    /// UI hosts use the count to re-render only when a timer or idle script
    /// actually ran.
    pub fn pump_events_counted(&mut self) -> (usize, Vec<String>) {
        let mut errors = Vec::new();
        let mut fired = 0;
        loop {
            match process_events(self, false, Some(&mut errors), false) {
                Ok(0) => break,
                Ok(n) => fired += n,
                Err(e) => {
                    errors.push(e.to_string());
                    break;
                }
            }
        }
        (fired, errors)
    }

    /// Whether any `after` timer or idle callback is still queued
    ///（本 interp 登记视图——AfterAssocData 律）。
    pub fn has_scheduled_events(&self) -> bool {
        crate::interp::eventloop::has_visible_events_for(self)
    }

    /// Milliseconds until the earliest timed event (0 when one is ready
    /// now), or `None` when only idle events (or none) are queued.
    /// E 批：线程级队列全视图（oracle notifier maxBlockTime 律）。
    pub fn next_event_delay_ms(&self) -> Option<u64> {
        crate::interp::eventloop::next_fire_ms(self)
    }
}

// ---------- Event processing ----------

/// Process ready events from the queue. Returns the number of events fired.
///
/// If `idle_only` is true, only idle events are processed.
/// Script errors: with an `errors` sink the messages are collected there
/// (host bridge); without one (console `vwait`/`update`) the accumulated
/// errorInfo is dumped to stderr — tclsh's bgerror face (after 事件实测：
/// `boom\n    while executing\n"…"\n    ("after" script)`；通道处理器/
/// accept 回调无尾帧——sockev 批钉形)。
fn process_events(
    interp: &mut Interp,
    idle_only: bool,
    mut errors: Option<&mut Vec<String>>,
    stop_on_hit: bool,
) -> Result<usize> {
    let mut fired = 0;

    // Pending background errors are serviced as idle handlers by the
    // thread-level event loop (Tcl_BackgroundException's DoWhenIdle), not
    // synchronously at entry: timers due in the same pass still fire first
    // and an interp deleted by one of them drops its queued errors.
    // 推迟的后台错误转储（reflected `chan postevent` 派发脚本错误——
    // tclsh Tcl_BackgroundException 面：报错排队，下一次事件循环进场
    // 才落 stderr / 收集槽；脚本不经事件循环结束则静默）。队列空则零
    // 动作（sockev 通道处理器路径的当场转储不受影响——既有钉形）。
    // update idletasks 同样转储（oracle 实测）。
    #[cfg(feature = "io")]
    if !interp.pending_bg_dumps.is_empty() {
        for dump in std::mem::take(&mut interp.pending_bg_dumps) {
            if let Some(sink) = errors.as_deref_mut() {
                sink.push(dump);
            } else {
                use std::io::Write;
                let _ = writeln!(std::io::stderr(), "{}", dump);
            }
        }
    }

    // 后台 `chan copy -command` 泵送（tclsh：update/vwait 驱动
    // TclCopyChannel；通道事件非 idle 事件——update idletasks 不泵）。
    // 文件类拷贝单次泵内排空、回调收累计总数；回调错误走 stderr
    // 转储（tclsh bgerror）并终止任务。
    // 门随 chan_io 模块走 `io`：std-without-io 组合（wasm guest）无
    // 通道任务，泵送为空。
    #[cfg(feature = "io")]
    if !idle_only {
        fired += crate::interp::commands::chan_io::pump_chan_copies(interp, errors.as_deref_mut());
        // 通道就绪事件（侦听 accept + fileevent/chan event 处理器）——
        // sockev 批。非 unix（net 退化构建）泵自然零事。
        #[cfg(feature = "net")]
        {
            fired += crate::interp::commands::chan_io::pump_channel_events(
                interp,
                errors.as_deref_mut(),
            );
        }
    }

    // E 批：线程级队列分派单点（计时器/idle 快照趟 + 通道入队事件——
    // oracle Tcl_DoOneEvent 律：任一 interp 的泵消费全部 interp 的到期
    // 事件、在各事件所有者语境求值）。
    fired += crate::interp::eventloop::process_events(
        interp,
        idle_only,
        errors.as_deref_mut(),
        stop_on_hit,
    )?;

    Ok(fired)
}

/// Execute a background event callback (`after`, `fileevent`, `chan copy`)
/// isolating the caller's error state and reporting uncaught errors to stderr
/// (or `errors` sink when hosted).
pub(crate) fn fire_event_script(
    interp: &mut Interp,
    script: &str,
    suffix: Option<&str>,
    errors: Option<&mut Vec<String>>,
) -> bool {
    // X13/timer-8.1（oracle 事件回调作用域律，2026-12-07）：事件回调
    // 一律**全局作用域**求值——tclsh 的 after/timer 回调不入调用方帧
    // （`proc foo { set x untouched; after 100 {set x after}; update }`
    // 的回调写 ::x、foo 局部不受染——rtcl 原形在调用方帧求值染局部）。
    // 帧 + ns 作用域全弹出（保存/恢复跨 update/vwait 泵）。
    let saved_frames = std::mem::take(&mut interp.frames);
    let saved_ns_stack = std::mem::take(&mut interp.ns.ns_stack);
    let saved_ns_frame_ids = std::mem::take(&mut interp.ns.ns_frame_ids);
    let saved_ns_level0 = std::mem::take(&mut interp.ns.ns_level0);
    let saved_phys = std::mem::replace(&mut interp.phys_call_frame, (0, None, None));
    let saved_ns = std::mem::replace(
        &mut interp.current_namespace,
        interp.syms.borrow_mut().intern("::"),
    );
    let mut errored = false;
    let saved_log = interp.error_state.save_log_state(true, false);
    interp.push_cmd_frame(crate::interp::tip280::CmdFrameKind::Eval, None, 1);
    interp.event_handler_depth += 1;
    let eval_res = interp.eval(script);
    interp.event_handler_depth -= 1;
    interp.pop_cmd_frame();
    // 作用域恢复先于错误落账（帧/ns 已回——errorInfo 的帧归因与调用
    // 方一致）。
    interp.frames = saved_frames;
    interp.ns.ns_stack = saved_ns_stack;
    interp.ns.ns_frame_ids = saved_ns_frame_ids;
    interp.ns.ns_level0 = saved_ns_level0;
    interp.phys_call_frame = saved_phys;
    interp.current_namespace = saved_ns;
    // X13/timer-5.1：vwait 停止旗检查（旗名在役且已置 = 中段断出）。
    // E 批：旗随队列走线程级——旗主 = 本事件所有者时才看旗变量
    //（跨 interp 事件的写入由旗主 vwait 循环边界检查覆盖）。
    crate::interp::eventloop::stop_check(interp.id, interp);
    if let Err(e) = eval_res {
        // X13/io.test（2026-12-09）：事件处理器内的 `exit` = **立即终止
        // 进程**（tclsh 律）——Exit 完成不进 bgerror/stderr 转储面，转存
        // `pending_exit`，vwait/update 泵出场时上抛（CLI TopExit）。
        if e.is_exit() {
            let code = match &e {
                Error::ControlFlow { value: Some(v), .. } => {
                    v.as_str().trim().parse::<i32>().unwrap_or(0)
                }
                _ => 0,
            };
            interp.error_state.restore_log_state(saved_log.clone());
            interp.pending_exit = Some(code);
            return true;
        }
        errored = true;
        // Tcl after/channel callback error -> Tcl_BackgroundException:
        // queue on the owner's idle list; HandleBgErrors runs at the next
        // idle point (not synchronously inside the timer dispatch pass).
        queue_background_error_with(interp, &e, suffix);
    }
    interp.error_state.restore_log_state(saved_log.clone());
    let _ = errors;
    errored
}

/// Return-options dict for a background error (`Tcl_GetReturnOptions` 面).
/// 字典以 **Value 列表** 构造（字符串 format 的 `{}` 引用在链文本含花
/// 括号时破字典——apply/lambda 的 errorInfo 链即含 `{s} {`，zlib-9.9
/// 钉形；列表值的 as_str 渲染自动转义）。
fn background_error_options(interp: &Interp, dump: &str) -> Value {
    Value::from_list(&[
        Value::from_str("-code"),
        Value::from_int(1),
        Value::from_str("-level"),
        Value::from_int(0),
        Value::from_str("-errorinfo"),
        Value::from_str(dump),
        Value::from_str("-errorcode"),
        Value::from_str(
            &interp
                .get_var("errorCode")
                .map(|v| v.as_str().to_string())
                .unwrap_or_else(|_| "NONE".to_string()),
        ),
    ])
}

/// The interpreter's single background-error owner (`HandleBgErrors` 面):
/// 在席 `interp bgerror` handler 顶替 stderr 转储——分发 prefix + (msg,
/// options dict)；handler 自身错误回落 stderr。缺省处理器经在席
/// `bgerror` proc（`::tcl::Bgerror msg options`）；两者皆无 = 原始链 →
/// stderr、脚本继续。事件回调与 OO 隐式销毁析构器错误共用此入口。
pub(crate) fn dispatch_background_error(
    interp: &mut Interp,
    msg: &str,
    dump: &str,
    options: Value,
    mut errors: Option<&mut Vec<String>>,
) {
    if interp.bg_error_break {
        return;
    }
    let handler = interp.bgerror_handler.clone();
    if let Some(prefix) = handler {
        let mut call: Vec<Value> = Vec::new();
        let parsed = Value::from_str(&prefix).as_list().map(|l| l.to_vec());
        match parsed {
            Some(l) if !l.is_empty() => call.extend(l),
            _ => call.push(Value::from_str(&prefix)),
        }
        call.push(Value::from_str(msg));
        call.push(options);
        if let Err(he) = interp.dispatch_values(&call) {
            use std::io::Write;
            let hdump = interp
                .error_state
                .take_info()
                .unwrap_or_else(|| he.to_string());
            let _ = writeln!(std::io::stderr(), "{}", hdump);
        }
    } else if interp.cmd.is_live("bgerror")
        || (interp.sub.is_safe && interp.sub.hidden_cmds.contains_key("bgerror"))
    {
        let call = vec![
            Value::from_str("::tcl::Bgerror"),
            Value::from_str(msg),
            options,
        ];
        if interp.dispatch_values(&call).is_err() {
            use std::io::Write;
            let _ = writeln!(std::io::stderr(), "{}", dump);
        }
    } else if errors.is_none() {
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), "{}", dump);
    }
    if let Some(sink) = errors.as_deref_mut() {
        sink.push(msg.to_string());
    }
}

/// `Tcl_BackgroundException(interp, code)`: 捕获当前错误为后台错误并排入
/// 空闲队列（下一次事件循环进场才分发；脚本不经事件循环结束则静默）。
pub(crate) fn queue_background_error(interp: &mut Interp, e: &Error) {
    queue_background_error_with(interp, e, None);
}

/// As [`queue_background_error`], appending the event-context suffix
/// (`("after" script)`) to the -errorinfo text.
pub(crate) fn queue_background_error_with(interp: &mut Interp, e: &Error, suffix: Option<&str>) {
    let msg = e.to_string();
    let mut dump = interp
        .error_state
        .take_info()
        .unwrap_or_else(|| msg.clone());
    if let Some(sfx) = suffix {
        dump.push_str(sfx);
    }
    let options = background_error_options(interp, &dump);
    interp
        .pending_bg_errors
        .push(crate::interp::BackgroundError { msg, dump, options });
    crate::interp::eventloop::mark_bg_idle_for(interp);
}

/// Service the interpreter's pending background errors (the idle
/// HandleBgErrors loop). Returns whether any error was processed.
pub(crate) fn drain_pending_background_errors(
    interp: &mut Interp,
    mut errors: Option<&mut Vec<String>>,
) -> bool {
    let errs = std::mem::take(&mut interp.pending_bg_errors);
    if errs.is_empty() {
        return false;
    }
    for err in errs {
        dispatch_background_error(
            interp,
            &err.msg,
            &err.dump,
            err.options,
            errors.as_deref_mut(),
        );
    }
    true
}

// ---------- Tests ----------

#[cfg(test)]
mod tests {
    use crate::interp::Interp;

    #[test]
    fn test_after_sleep() {
        let mut interp = Interp::new();
        // after 0 should return immediately (sleep 0ms)
        let r = interp.eval("after 0").unwrap();
        assert_eq!(r.as_str(), "");
    }

    #[test]
    fn test_after_schedule_and_info() {
        let mut interp = Interp::new();
        let id = interp.eval("after 100000 {set x 1}").unwrap();
        assert!(id.as_str().starts_with("after#"));

        // after info should list the event
        let info = interp.eval("after info").unwrap();
        assert!(info.as_str().contains(id.as_str()));

        // after info <id> should return script + type
        let detail = interp.eval(&format!("after info {}", id.as_str())).unwrap();
        assert!(detail.as_str().contains("set x 1"));
        assert!(detail.as_str().contains("timer"));
    }

    #[test]
    fn test_after_cancel_by_id() {
        let mut interp = Interp::new();
        let id = interp.eval("after 100000 {set x 1}").unwrap();
        interp
            .eval(&format!("after cancel {}", id.as_str()))
            .unwrap();
        let info = interp.eval("after info").unwrap();
        assert_eq!(info.as_str(), "");
    }

    #[test]
    fn test_after_cancel_by_script() {
        let mut interp = Interp::new();
        interp.eval("after 100000 {set x 1}").unwrap();
        interp.eval("after cancel {set x 1}").unwrap();
        let info = interp.eval("after info").unwrap();
        assert_eq!(info.as_str(), "");
    }

    #[test]
    fn test_after_idle() {
        let mut interp = Interp::new();
        let id = interp.eval("after idle {set x 42}").unwrap();
        assert!(id.as_str().starts_with("after#"));

        let detail = interp.eval(&format!("after info {}", id.as_str())).unwrap();
        assert!(detail.as_str().contains("idle"));

        // update should fire idle events
        interp.eval("update").unwrap();
        let x = interp.eval("set x").unwrap();
        assert_eq!(x.as_str(), "42");
    }

    #[test]
    fn test_after_timed_fires_on_update() {
        let mut interp = Interp::new();
        // Schedule event with 0ms delay (fires immediately)
        interp.eval("after 0 {set y hello}").unwrap();
        // Small sleep to ensure time passes
        std::thread::sleep(std::time::Duration::from_millis(10));
        interp.eval("update").unwrap();
        let y = interp.eval("set y").unwrap();
        assert_eq!(y.as_str(), "hello");
    }

    #[test]
    fn test_update_idletasks() {
        let mut interp = Interp::new();
        // Schedule a timed event and an idle event
        interp.eval("after 0 {set a timer_fired}").unwrap();
        interp.eval("after idle {set b idle_fired}").unwrap();

        // update idletasks should only fire idle events
        interp.eval("update idletasks").unwrap();

        // Idle event should have fired
        let b = interp.eval("set b").unwrap();
        assert_eq!(b.as_str(), "idle_fired");

        // Timer event should still be pending (idletasks doesn't process timers)
        assert!(interp.eval("set a").is_err());
    }

    #[test]
    fn test_vwait_with_after() {
        let mut interp = Interp::new();
        // Schedule setting the watched variable after 0ms
        interp.eval("after 0 {set done 1}").unwrap();
        interp.eval("vwait done").unwrap();
        let done = interp.eval("set done").unwrap();
        assert_eq!(done.as_str(), "1");
    }

    #[test]
    fn test_after_multiple_events_order() {
        let mut interp = Interp::new();
        interp.eval("set result {}").unwrap();
        interp.eval("after 0 {append result a}").unwrap();
        interp.eval("after 0 {append result b}").unwrap();
        interp.eval("after 0 {append result c}").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(10));
        interp.eval("update").unwrap();
        let r = interp.eval("set result").unwrap();
        assert_eq!(r.as_str(), "abc");
    }

    #[test]
    fn test_post_event_and_pump() {
        let mut interp = Interp::new();
        interp.post_event("set injected hello");
        interp.post_event("set second world");
        let errors = interp.pump_events();
        assert!(errors.is_empty(), "clean pump: {:?}", errors);
        assert_eq!(interp.eval("set injected").unwrap().as_str(), "hello");
        assert_eq!(interp.eval("set second").unwrap().as_str(), "world");
        // Queue drained
        assert!(interp.eval("after info").unwrap().as_str().is_empty());
    }

    #[test]
    fn test_pump_events_collects_errors() {
        let mut interp = Interp::new();
        interp.post_event("nosuchcmd x");
        interp.post_event("set survived 1");
        let errors = interp.pump_events();
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("nosuchcmd"));
        // Later events still fire after an error
        assert_eq!(interp.eval("set survived").unwrap().as_str(), "1");
    }
}

// ── timer — 9.1's monotonic microsecond timer ensemble (doc/timer.n,
// tclTimer.c).  Built on the after event queue (millisecond resolution);
// the error faces are pinned on the 9.1 oracle (judge/probes/timer91.tcl).

const TIMER_UNITS: [&str; 6] = ["us", "microseconds", "milliseconds", "ms", "s", "seconds"];

/// Unit -> microseconds (exact wins over unique prefix; bad/ambiguous
/// report `bad unit ... must be us, microseconds, milliseconds, ms, s,
/// or seconds`).
fn timer_unit_us(interp: &mut Interp, word: &str) -> Result<u64> {
    const UNIT_LIST: &str = "us, microseconds, milliseconds, ms, s, or seconds";
    let resolved = if TIMER_UNITS.contains(&word) {
        match word {
            "us" | "microseconds" => 1u64,
            "ms" | "milliseconds" => 1_000,
            "s" | "seconds" => 1_000_000,
            _ => unreachable!(),
        }
    } else {
        let hits: Vec<&str> = TIMER_UNITS
            .iter()
            .copied()
            .filter(|u| u.starts_with(word))
            .collect();
        match hits.as_slice() {
            [one] => match *one {
                "us" | "microseconds" => 1u64,
                "ms" | "milliseconds" => 1_000,
                "s" | "seconds" => 1_000_000,
                _ => unreachable!(),
            },
            _ => {
                super::list::set_error_code(interp, &ec::lookup_index_unit(&word));
                let kind = if hits.is_empty() { "bad" } else { "ambiguous" };
                return Err(Error::runtime(
                    format!("{} unit \"{}\": must be {}", kind, word, UNIT_LIST),
                    ErrorCode::Generic,
                ));
            }
        }
    };
    Ok(resolved)
}

/// `timer in|at time unit script` — the delay in microseconds, from an
/// integer (`expected integer but got "2x"`).
fn timer_delay_us(interp: &mut Interp, time: &str) -> Result<u64> {
    use crate::types::bignum::{parse_int, IntRep};
    match parse_int(time) {
        Some(IntRep::I64(i)) if i >= 0 => Ok(i as u64),
        Some(IntRep::I64(_)) => {
            super::list::set_error_code(interp, ec::TCL_OPERATION_TIMER_NEGARG);
            Err(Error::runtime(
                "bad argument \"time\": must be non-negative integer",
                ErrorCode::Generic,
            ))
        }
        _ => {
            super::list::set_error_code(interp, ec::TCL_VALUE_NUMBER);
            Err(Error::runtime(
                format!("expected integer but got \"{}\"", time),
                ErrorCode::Generic,
            ))
        }
    }
}

pub fn cmd_timer(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(Error::wrong_args_with_usage(
            "timer",
            2,
            args.len(),
            "subcommand ?arg ...?",
        ));
    }
    let raw = args[1].as_str();
    const TIMER_SUBCMDS: [&str; 6] = ["at", "cancel", "idle", "in", "info", "sleep"];
    let sub = if TIMER_SUBCMDS.contains(&raw) {
        raw.to_string()
    } else {
        let hits: Vec<&str> = TIMER_SUBCMDS
            .iter()
            .copied()
            .filter(|s| s.starts_with(raw))
            .collect();
        match hits.as_slice() {
            [one] => (*one).to_string(),
            _ => {
                super::list::set_error_code(interp, &ec::lookup_subcommand(&raw));
                return Err(Error::runtime(
                    format!(
                        "unknown or ambiguous subcommand \"{}\": must be at, cancel, idle, in, info, or sleep",
                        raw
                    ),
                    ErrorCode::Generic,
                ));
            }
        }
    };

    let rest = &args[2..];
    match sub.as_str() {
        // timer in time unit script / timer at time unit script
        "in" | "at" => {
            // oracle 9.1 钉形（timer.test 12.1/12.2 双向）：**精确 4 词
            // 形** `timer in|at time unit script`——多词（<3 或 >3）一律
            // wrong # args（`timer in 0 ms cmd junk` 亦拒）。
            if rest.len() != 3 {
                return Err(Error::wrong_args_with_usage(
                    "timer",
                    0,
                    0,
                    format!("{} time unit script", sub),
                ));
            }
            // X13/timer-14.2：at 臂用带符号时刻（负 = 过去）；in 保留
            // NEGARG 拒（timer_delay_us）。
            use crate::types::bignum::{parse_int, IntRep};
            let delay_us_raw: i64 = match parse_int(rest[0].as_str()) {
                Some(IntRep::I64(i)) => i,
                Some(_) => i64::MAX,
                None => {
                    super::list::set_error_code(interp, ec::TCL_VALUE_NUMBER);
                    return Err(Error::runtime(
                        format!("expected integer but got \"{}\"", rest[0].as_str()),
                        ErrorCode::Generic,
                    ));
                }
            };
            let delay_us = if sub == "in" {
                timer_delay_us(interp, rest[0].as_str())?
            } else {
                delay_us_raw.max(0) as u64
            };
            let unit_us = timer_unit_us(interp, rest[1].as_str())?;
            // X13/timer-12.8（oracle 内部表示溢出律，2026-12-07/08）：单调
            // 基 fire 时刻超出内部 LLONG_MAX µs = `time too far away`
            // （TCL TIME OVERFLOW）——tclTimer 内部比较 µs 级；基 =
            // **clock monotonic 同源**（now_ms = epoch 域——12.8 的
            // max 构造对 epoch 基不溢）；总量 = delay × unit（i128 宽
            // 化——u64 相乘曾回绕吞检）。
            let now_mono_us = monotonic_base_us() as i128;
            if sub == "in"
                && now_mono_us + (delay_us as i128) * (unit_us as i128) > i64::MAX as i128
            {
                super::list::set_error_code(interp, ec::TCL_TIME_OVERFLOW);
                return Err(Error::runtime("time too far away", ErrorCode::Generic));
            }
            let script = rest[2].as_str().to_string();
            if sub == "in" {
                let ms = delay_us.saturating_mul(unit_us).div_ceil(1_000);
                // X13/timer-14.1：info 域 = monotonic，绝对 µs = 单调现值
                // + delay×unit（i128 和——int64 内钳存）。
                let abs = (monotonic_base_us() as i128) + (delay_us as i128) * (unit_us as i128);
                let abs = abs.clamp(0, i64::MAX as i128) as i64;
                let id = schedule_event_info(interp, ms, script, false, 1, abs);
                Ok(Value::from_str(&format!("after#{}", id)))
            } else {
                // timer at: absolute monotonic microsecond time; fire as
                // soon as now() >= time (past times fire on the next
                // event pass).  ms rounding mirrors the `in` form.
                // X13/timer-1.1.2（oracle 钟 源律，2026-12-07）：`timer
                // at` 的绝对时间走 **epoch** 基准（tcltest 的调用形 =
                // clock microseconds + 偏移）——delta 对 epoch 现值求差
                // （原形 now_ms = 单调钟，量纲错位 → 目标落到小时外，
                // vwait 永等挂死）。
                // X13/timer-14.2（oracle 负 target 律，2026-12-08）：at =
                // **绝对时刻**——负值 = 过去 = 即发（in 的 NEGARG 律不
                // 适用；`timer at -1 s` 收，info 形 {script wallclock 0}）。
                let now_us = epoch_microseconds(interp);
                let target_i = (delay_us_raw as i128).saturating_mul(unit_us as i128);
                let delta_ms = if target_i < 0 {
                    0
                } else {
                    let target_us = target_i.clamp(0, i64::MAX as i128) as u64;
                    target_us.saturating_sub(now_us).div_ceil(1_000)
                };
                // X13/timer-13.8+14.1（oracle 溢出界律，2026-12-08）：
                // target µs + **1e6（秒级比较余量——12.9 构造注「加一
                // 秒」同源）** > LLONG_MAX = 拒。两钉形界：13.8
                // (…854000000µs+1e6 > MAX 拒)、14.1 (…853000000+1e6 <
                // MAX 收)——ns 二次转换律过度拒（14.1 同样溢）退役。
                if target_i + 1_000_000 > i64::MAX as i128 {
                    super::list::set_error_code(interp, ec::TCL_TIME_OVERFLOW);
                    return Err(Error::runtime("time too far away", ErrorCode::Generic));
                }
                let id = schedule_event_info(
                    interp,
                    delta_ms,
                    script,
                    false,
                    2,
                    target_i.clamp(0, i64::MAX as i128) as i64,
                );
                Ok(Value::from_str(&format!("after#{}", id)))
            }
        }
        // timer sleep for|until time ?unit?
        "sleep" => {
            if rest.len() != 2 && rest.len() != 3 {
                return Err(Error::wrong_args_with_usage(
                    "timer",
                    0,
                    0,
                    "sleep option time ?unit?",
                ));
            }
            let mode = rest[0].as_str();
            if mode != "for" && mode != "until" {
                super::list::set_error_code(interp, &ec::lookup_index_option(&mode));
                return Err(Error::runtime(
                    format!("bad option \"{}\": must be for or until", mode),
                    ErrorCode::Generic,
                ));
            }
            let delay_us = timer_delay_us(interp, rest[1].as_str())?;
            // X13/timer-15.10/15.11（oracle 默认单位律，2026-12-08）：
            // `sleep for` 缺省 = ms（15.10：100 → ~100ms）；`sleep
            // until` 缺省 = **秒**（15.11：until <clock seconds>+2 =
            // ~2s——绝对时刻的 epoch 秒形）。
            let unit_us = if rest.len() == 3 {
                timer_unit_us(interp, rest[2].as_str())?
            } else if mode == "until" {
                1_000_000
            } else {
                1_000
            };
            let total_us = delay_us.saturating_mul(unit_us);
            // X13/timer-15.5（oracle 溢出律，2026-12-08）：sleep 同溢出
            // 律——比较基 = **clock monotonic 同源**（15.5 构造 = MAX -
            // monotonic + 1e6；now_ms 钟源与构造钟源错位 1e6 余量曾漏
            // 检——真实 292k 年 sleep = 测试挂死）。
            if (monotonic_base_us() as i128) + total_us as i128 > i64::MAX as i128 {
                super::list::set_error_code(interp, ec::TCL_TIME_OVERFLOW);
                return Err(Error::runtime("time too far away", ErrorCode::Generic));
            }
            if mode == "for" {
                let ms = total_us.div_ceil(1_000);
                interp
                    .host
                    .clock
                    .sleep_ms(ms)
                    .map_err(|e| Error::runtime(format!("timer: {e}"), ErrorCode::Generic))?;
            } else {
                // timer sleep until：同 `timer at` 的 epoch 基准律。
                let now_us = epoch_microseconds(interp);
                let delta_ms = total_us.saturating_sub(now_us).div_ceil(1_000);
                interp
                    .host
                    .clock
                    .sleep_ms(delta_ms)
                    .map_err(|e| Error::runtime(format!("timer: {e}"), ErrorCode::Generic))?;
            }
            Ok(Value::empty())
        }
        // timer cancel id|script — a miss is a silent no-op (pinned).
        "cancel" => {
            if rest.len() != 1 {
                return Err(Error::wrong_args_with_usage(
                    "timer",
                    0,
                    0,
                    "cancel id|script",
                ));
            }
            let cancel_args = [
                Value::from_str("after"),
                Value::from_str("cancel"),
                rest[0].clone(),
            ];
            after_cancel(interp, &cancel_args)
        }
        // timer idle script
        "idle" => {
            if rest.len() != 1 {
                return Err(Error::wrong_args_with_usage("timer", 0, 0, "idle script"));
            }
            let id = schedule_event(interp, 0, rest[0].as_str().to_string(), true);
            Ok(Value::from_str(&format!("after#{}", id)))
        }
        // timer info ?id?
        "info" => {
            if rest.len() > 1 {
                return Err(Error::wrong_args_with_usage("timer", 0, 0, "info ?id?"));
            }
            let mut info_args = vec![Value::from_str("after"), Value::from_str("info")];
            if rest.len() == 1 {
                info_args.push(rest[0].clone());
            }
            after_info(interp, &info_args)
        }
        _ => unreachable!("timer subcommand"),
    }
}
