//! 线程级事件环路（E 批：用户两原则裁决的落地）。
//!
//! oracle 机制对应物（只读参考 .refer/tcl910/tcl9.1.0/generic/）：
//! - `tclTimer.c` ThreadSpecificData：timer/idle 队列 = **每线程**
//!   （与 notifier 同体）；`afterId` = 线程级计数器（跨 interp 唯一）。
//! - `tclTimer.c` AfterAssocData：每 interp 的「tclAfter」关联数据 =
//!   after 事件的**所有者登记**——`after info`/`after cancel`（id 或
//!   脚本文）只看本 interp 的登记（TimerCancelDo/TimerInfoDo 只搜
//!   assocPtr）；回调 AfterProc 在 `assocPtr->interp`（所有者）上
//!   TCL_EVAL_GLOBAL 求值。
//! - `tclEvent.c` Tcl_DoOneEvent：分派单点——任一 interp 的
//!   update/vwait/pump 从**同一线程队列**取下一就绪事件、在事件携带的
//!   所有者 interp 上求值、回队列。interp 删除（Tcl_InterpDeleted 律
//!   + AfterCleanupProc）→ 其在队事件分派时自弃。
//! - 事件回调期 recursionlimit 以**所有者 interp** 的 limit 裁决
//!   （interp.test 29.3.10b/11b 律：回调在 owner 上 eval，owner 的
//!   num_levels/max_call_depth 记账）。
//!
//! rtcl 的所有者句柄 = (`InterpId`, path)：InterpId 在 Interp::new 时
//! 从线程计数器分配（树 = 登记表；interp 删除 = 树里摘除）；path =
//! 自树根到该 interp 的名字链（interp_cmd 的 chain_top/locate 指针
//! 纪律——IN_FLIGHT 在飞记录一并解析）。分派期解析失败（表里不在、
//! 不在飞）或 InterpId 不合（同名路径被新建 interp 复用）= 句柄失效
//! = 事件自弃。
//!
//! 停止旗（vwait stop flag，X13/timer-5.1 面）随队列走线程级：旗名 +
//! 旗主 InterpId；fire_event_script 的中段检查只在「事件所有者 =
//! 旗主」时看旗变量（跨 interp 事件的写入由 vwait 循环边界检查覆盖
//! ——写 trace 落在旗主 interp 上）。

use crate::error::Result;
use crate::interp::Interp;

/// 所有者句柄：InterpId + 自树根名字链。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OwnerHandle {
    /// Interp::new 时分配的线程唯一 id（登记表主键）。
    pub id: u64,
    /// 自树根到该 interp 的名字链（interp 命令路径语义）。
    pub path: Vec<String>,
}

/// 事件种类（`after`/`timer` 可见面 vs 通道就绪事件内部面）。
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code)]
pub(crate) enum EventKind {
    /// after/timer/idle 排程事件：`after info` 可见、`after cancel`
    /// 可达、触发带 `("after" script)` 尾帧。
    After,
    /// 通道就绪事件（fileevent/chan event 处理器、socket accept 回调
    /// ——入队模型）：对 after info/cancel 不可见；分派前复核通道仍在
    /// 席；错误触发一次即摘除对应方向处理器（9.1 per-表项钉形）。
    /// `dir`: None = accept 回调（无处理器摘除面）；Some(1)=readable、
    /// Some(2)=writable。
    Channel { chan: String, dir: Option<u8> },
}

/// 一个在队事件（线程级队列的元素；oracle 的 AfterInfo+TimerHandler
/// 复合体对应物）。
#[derive(Debug, Clone)]
pub(crate) struct OwnedEvent {
    /// 事件 ID（线程级 afterId——跨 interp 唯一，oracle 钉形）。
    pub id: u64,
    /// 绝对触发时刻（毫秒，`Instant` 域）；idle 事件为 0。
    pub fire_at_ms: u64,
    /// 触发脚本（通道事件 = 入队时已拼好的调用词串）。
    pub script: String,
    /// 是否 idle 事件（`after idle`/`timer idle`）。
    pub is_idle: bool,
    /// X13/timer-14.x 信息域 — 0 = after 形、1 = monotonic、2 =
    /// wallclock（`after info` 细节形）。
    pub info_domain: u8,
    /// 域 1/2 的绝对时刻 µs。
    pub info_abs_us: i64,
    /// 所有者句柄（AfterAssocData 对应物）。
    pub owner: OwnerHandle,
    /// 事件种类。
    pub kind: EventKind,
}

impl OwnedEvent {
    /// `after info` 可见性：只有排程面事件入列（通道事件是内部面）。
    fn visible(&self) -> bool {
        self.kind == EventKind::After
    }
}

/// vwait 停止旗条目（旗名 + 旗主 InterpId）。
#[derive(Debug, Clone)]
pub(crate) struct StopEntry {
    pub owner_id: u64,
    pub name: String,
}

/// 线程级事件环路状态（tclTimer.c ThreadSpecificData 对应物）。
struct ThreadEventLoop {
    /// 在队事件（timer/idle + 通道就绪事件；fire_at,id 序出队）。
    queue: Vec<OwnedEvent>,
    /// 泵的**快照批**（X13/timer-5.1/3.3：趟内新增让下一趟；重入
    /// cancel 触达批——批挂队列不挂 interp，跨 interp 同律）。
    batch: Option<Vec<OwnedEvent>>,
    /// 线程级 afterId 计数器（oracle tsdPtr->afterId；只被 after/timer
    /// 排程消费——通道事件走独立段，见 CHAN_ID_BASE）。
    next_event_id: u64,
    /// 通道就绪事件 id（CHAN_ID_BASE 起段）。
    next_chan_event_id: u64,
    /// InterpId 分配器（Interp::new 时取号——登记表主键）。
    next_interp_id: u64,
    /// vwait 停止旗（随队列走线程级；嵌套 vwait 保存/复原外层的）。
    stop: Option<StopEntry>,
    /// 停止旗已置位（中段断出——timer-5.1 的 hit 位）。
    stop_hit: bool,
    /// vwait 调用序号（每 vwait 独占旗——嵌套互不误触）。
    vwait_seq: u64,
    /// Pending background-error idle handlers (one entry per owner interp;
    /// Tcl_DoWhenIdle(HandleBgErrors, assocPtr) analogue).
    bg_idle: Vec<OwnerHandle>,
}

thread_local! {
    static EVENT_LOOP: std::cell::RefCell<ThreadEventLoop> =
        const { std::cell::RefCell::new(ThreadEventLoop {
            queue: Vec::new(),
            batch: None,
            next_event_id: 0,
            next_chan_event_id: CHAN_ID_BASE,
            next_interp_id: 0,
            stop: None,
            stop_hit: false,
            vwait_seq: 0,
            bg_idle: Vec::new(),
        }) };
}

/// 通道就绪事件的 id 段基址（与 afterId 不同空间——oracle 的 afterId
/// 只被 `after`/`timer` 排程消费，通道回调不占 after 号；1<<62 远超
/// 任何 after 序，fire_at=0 主序下通道事件自序入批）。
const CHAN_ID_BASE: u64 = 1u64 << 62;

// ── InterpId 分配（Interp::new 调用；登记表 = interp 树本身）───────

pub(crate) fn alloc_interp_id() -> u64 {
    EVENT_LOOP.with(|el| {
        let mut el = el.borrow_mut();
        let id = el.next_interp_id;
        el.next_interp_id += 1;
        id
    })
}

// ── 所有者句柄 ─────────────────────────────────────────────────

/// 本 interp 的所有者句柄（InterpId + 自树根名字链）。路径解析走
/// interp_cmd 的指针纪律（chain_top/path_down——IN_FLIGHT 在飞记录
/// 一并解析，`interp eval x {…}` 里的 x 同样可算）。
pub(crate) fn owner_handle(interp: &Interp) -> OwnerHandle {
    let ptr = interp as *const Interp as *mut Interp;
    let root = super::commands::interp_cmd::chain_top_ptr(ptr);
    let path = if root == ptr {
        Vec::new()
    } else {
        super::commands::interp_cmd::path_down(root, ptr).unwrap_or_default()
    };
    OwnerHandle {
        id: interp.id,
        path,
    }
}

/// 句柄解析：自 `current` 的树根按名字链下行，id 合缝才算在席。
/// 返回该 interp 指针；None = 亡 interp / 同名复用（句柄失效）。
fn resolve_owner(current: &Interp, owner: &OwnerHandle) -> Option<*mut Interp> {
    let cur_ptr = current as *const Interp as *mut Interp;
    if owner.id == current.id {
        return Some(cur_ptr);
    }
    let root = super::commands::interp_cmd::chain_top_ptr(cur_ptr);
    let found = super::commands::interp_cmd::locate(root, &owner.path)?;
    // SAFETY: found 是树内或在飞的 interp（child_of 纪律），此刻活着。
    let found_id = unsafe { (*found).id };
    (found_id == owner.id).then_some(found)
}

// ── 排程 / 取消 / info（AfterAssocData 每 interp 视图）──────────

fn now_ms(interp: &Interp) -> u64 {
    interp.host.clock.now_ms() as u64
}

/// 排程一个事件（所有者 = 调用 interp）。返回事件 id。
/// - After 类：id = 线程级 afterId（oracle tsdPtr->afterId 律），
///   fire_at = now + delay（idle = 0）。
/// - Channel 类：id = CHAN_ID_BASE 段独立序（**不占 afterId**——oracle
///   的 accept/fileevent 回调不在 after 号空间）；fire_at = 0——入队
///   事件在本泵程的分派单点先于计时器批求值（旧「泵送先于计时器」
///   的序律保持）。
pub(crate) fn schedule_event(
    interp: &mut Interp,
    delay_ms: u64,
    script: String,
    is_idle: bool,
    info_domain: u8,
    info_abs_us: i64,
    kind: EventKind,
) -> u64 {
    let owner = owner_handle(interp);
    EVENT_LOOP.with(|el| {
        let mut el = el.borrow_mut();
        let (id, fire_at_ms) = match &kind {
            EventKind::After => {
                let id = el.next_event_id;
                el.next_event_id += 1;
                let fire_at_ms = if is_idle {
                    0
                } else {
                    now_ms(interp) + delay_ms
                };
                (id, fire_at_ms)
            }
            EventKind::Channel { .. } => {
                let id = el.next_chan_event_id;
                el.next_chan_event_id += 1;
                (id, 0)
            }
        };
        el.queue.push(OwnedEvent {
            id,
            fire_at_ms,
            script,
            is_idle,
            info_domain,
            info_abs_us,
            owner,
            kind,
        });
        id
    })
}

/// `after cancel <id>`：本 interp 登记内的 id 摘除（队列 + 泵批双侧）。
/// 返回是否摘到（oracle：未命中 = 静默无操作）。
pub(crate) fn cancel_by_id(interp: &Interp, id: u64) -> bool {
    let mine = interp.id;
    EVENT_LOOP.with(|el| {
        let mut el = el.borrow_mut();
        let hit = el
            .queue
            .iter()
            .any(|ev| ev.visible() && ev.id == id && ev.owner.id == mine);
        el.queue.retain(|ev| !(ev.id == id && ev.owner.id == mine));
        if let Some(b) = el.batch.as_mut() {
            b.retain(|ev| !(ev.id == id && ev.owner.id == mine));
        }
        hit
    })
}

/// `after cancel <script>`：本 interp 登记内的脚本文摘除（interp 本地
/// ——timer-6.15 律：父层 cancel 不删子 interp 的事件）。
pub(crate) fn cancel_by_script(interp: &Interp, script: &str) -> bool {
    let mine = interp.id;
    EVENT_LOOP.with(|el| {
        let mut el = el.borrow_mut();
        let hit = el
            .queue
            .iter()
            .any(|ev| ev.visible() && ev.script == script && ev.owner.id == mine);
        el.queue
            .retain(|ev| !(ev.script == script && ev.owner.id == mine));
        if let Some(b) = el.batch.as_mut() {
            b.retain(|ev| !(ev.script == script && ev.owner.id == mine));
        }
        hit
    })
}

/// `after info`（无参）：本 interp 登记的可见事件 id 列（队列 + 泵批
/// 在途——快照趟内批中未触发者同列，oracle 8.3/8.4 钉形）。
pub(crate) fn info_ids(interp: &Interp) -> Vec<u64> {
    let mine = interp.id;
    EVENT_LOOP.with(|el| {
        let el = el.borrow();
        let mut ids: Vec<u64> = el
            .queue
            .iter()
            .filter(|ev| ev.visible() && ev.owner.id == mine)
            .map(|ev| ev.id)
            .collect();
        if let Some(b) = el.batch.as_ref() {
            ids.extend(
                b.iter()
                    .filter(|ev| ev.visible() && ev.owner.id == mine)
                    .map(|ev| ev.id),
            );
        }
        ids
    })
}

/// `after info <id>`：查本 interp 登记的事件细节（None = 不存在——含
/// 他人所有者的情况，oracle assocPtr 视图律）。
pub(crate) fn info_lookup(interp: &Interp, id: u64) -> Option<(String, bool, u8, i64)> {
    let mine = interp.id;
    EVENT_LOOP.with(|el| {
        let el = el.borrow();
        let mut found = el
            .queue
            .iter()
            .find(|ev| ev.id == id && ev.owner.id == mine && ev.visible());
        if found.is_none() {
            if let Some(b) = el.batch.as_ref() {
                found = b
                    .iter()
                    .find(|ev| ev.id == id && ev.owner.id == mine && ev.visible());
            }
        }
        found.map(|ev| {
            (
                ev.script.clone(),
                ev.is_idle,
                ev.info_domain,
                ev.info_abs_us,
            )
        })
    })
}

/// 本 interp 登记内是否有在队可见事件（vwait would-wait-forever 判）。
pub(crate) fn has_visible_events_for(interp: &Interp) -> bool {
    let mine = interp.id;
    EVENT_LOOP.with(|el| {
        let el = el.borrow();
        el.queue
            .iter()
            .any(|ev| ev.visible() && ev.owner.id == mine)
            || el
                .batch
                .as_ref()
                .map(|b| b.iter().any(|ev| ev.visible() && ev.owner.id == mine))
                .unwrap_or(false)
    })
}

/// 线程队列里是否有任何 interp 的在队可见事件（跨 interp 编排期
/// vwait 的等面——oracle 的 notifier 是进程级的：child 的计时器同样
/// 占睡眠面）。
pub(crate) fn has_visible_events_any() -> bool {
    EVENT_LOOP.with(|el| el.borrow().queue.iter().any(|ev| ev.visible()))
}

/// 线程队列里是否有任何 interp 的在队 idle 事件（vwait 无计时器有
/// socket 面时的 idle 先泵判）。
#[allow(dead_code)]
pub(crate) fn has_idle_events_any() -> bool {
    EVENT_LOOP.with(|el| {
        el.borrow()
            .queue
            .iter()
            .any(|ev| ev.visible() && ev.is_idle)
    })
}

/// 线程队列里下一到期可见事件的绝对时刻（全部 interp 的计时器一并
/// 计——oracle notifier 的 maxBlockTime 律）；None = 只有 idle 或无。
pub(crate) fn next_fire_ms(interp: &Interp) -> Option<u64> {
    EVENT_LOOP
        .with(|el| {
            el.borrow()
                .queue
                .iter()
                .filter(|ev| ev.visible() && !ev.is_idle)
                .map(|ev| ev.fire_at_ms)
                .min()
        })
        .map(|fire_at| fire_at.saturating_sub(now_ms(interp)))
}

// ── vwait 停止旗（线程级；旗随队列走）──────────────────────────

/// 进 vwait：生成新旗名（调用序号——嵌套互不误触）、换上新停止旗。
/// 返回 (旗名, 旧旗, 旧 hit 位)——出 vwait 时 [`stop_restore`] 复原。
pub(crate) fn stop_push(current: &Interp) -> (String, Option<StopEntry>, bool) {
    EVENT_LOOP.with(|el| {
        let mut el = el.borrow_mut();
        let seq = el.vwait_seq;
        el.vwait_seq = seq.wrapping_add(1);
        let saved_hit = el.stop_hit;
        let flag = format!("::__rtcl_vwait_fired_{}", seq);
        let saved = el.stop.replace(StopEntry {
            owner_id: current.id,
            name: flag.clone(),
        });
        el.stop_hit = false;
        (flag, saved, saved_hit)
    })
}

/// 出 vwait：复原外层旗与 hit 位。
pub(crate) fn stop_restore(saved: Option<StopEntry>, saved_hit: bool) {
    EVENT_LOOP.with(|el| {
        let mut el = el.borrow_mut();
        el.stop = saved;
        el.stop_hit = saved_hit;
    });
}

/// 取停止旗名（vwait 循环读旗变量用）。
#[allow(dead_code)]
pub(crate) fn stop_name() -> Option<String> {
    EVENT_LOOP.with(|el| el.borrow().stop.as_ref().map(|s| s.name.clone()))
}

/// fire_event_script 的中段检查（X13/timer-5.1）：旗在役、旗主 =
/// 本事件所有者、旗变量已置 = hit。跨 interp 事件（owner ≠ 旗主）
/// 不中段断出——旗主自己的 vwait 循环边界检查覆盖（写 trace 落旗主）。
pub(crate) fn stop_check(owner_id: u64, interp: &Interp) {
    EVENT_LOOP.with(|el| {
        let mut el = el.borrow_mut();
        if let Some(s) = el.stop.as_ref() {
            if s.owner_id == owner_id
                && interp
                    .get_var(&s.name)
                    .map(|v| v.as_str() == "1")
                    .unwrap_or(false)
            {
                el.stop_hit = true;
            }
        }
    })
}

/// vwait 循环的停面：hit 位或旗变量已置。
pub(crate) fn stop_fired(current: &Interp) -> bool {
    EVENT_LOOP.with(|el| {
        let el = el.borrow();
        if el.stop_hit {
            return true;
        }
        match el.stop.as_ref() {
            Some(s) if s.owner_id == current.id => current
                .get_var(&s.name)
                .map(|v| v.as_str() == "1")
                .unwrap_or(false),
            _ => false,
        }
    })
}

/// oracle AfterCleanupProc 对应物：interp 删除时注销其在队事件
/// （队列 + 泵批双侧；亡 interp 的在队事件不再分派）。
pub(crate) fn purge_owner(owner_id: u64) {
    // An Interp may live in a thread-local and be dropped during thread exit,
    // after EVENT_LOOP's own TLS slot is already destroyed; try_with keeps the
    // destructor panic-free (there are no live events to purge then).
    let _ = EVENT_LOOP.try_with(|el| {
        let mut el = el.borrow_mut();
        el.queue.retain(|ev| ev.owner.id != owner_id);
        if let Some(b) = el.batch.as_mut() {
            b.retain(|ev| ev.owner.id != owner_id);
        }
        el.bg_idle.retain(|o| o.id != owner_id);
    });
}

/// Register that `interp` has pending background errors to deliver at the
/// next idle point (Tcl_BackgroundException's Tcl_DoWhenIdle(HandleBgErrors)).
pub(crate) fn mark_bg_idle_for(interp: &Interp) {
    let h = owner_handle(interp);
    EVENT_LOOP.with(|el| {
        let mut el = el.borrow_mut();
        if !el.bg_idle.iter().any(|x| x.id == h.id) {
            el.bg_idle.push(h);
        }
    });
}

/// Service pending background-error idle handlers whose owner still lives.
/// Returns whether any handler ran (or any queued errors were consumed).
fn drain_bg_idle(interp: &mut Interp, mut errors: Option<&mut Vec<String>>) -> bool {
    let handles = EVENT_LOOP.with(|el| std::mem::take(&mut el.borrow_mut().bg_idle));
    if handles.is_empty() {
        return false;
    }
    let mut did = false;
    for h in handles {
        if h.id == interp.id {
            if super::commands::event::drain_pending_background_errors(
                interp,
                errors.as_deref_mut(),
            ) {
                did = true;
            }
        } else {
            if resolve_owner(interp, &h).is_none() {
                continue;
            }
            let cur_ptr = interp as *const Interp as *mut Interp;
            let root = super::commands::interp_cmd::chain_top_ptr(cur_ptr);
            // SAFETY: same root/tree pointer discipline as the event loop above.
            let root_mut = unsafe { &mut *root };
            let mut local_did = false;
            let _ = super::commands::interp_cmd::with_child_names(root_mut, &h.path, |owner| {
                if super::commands::event::drain_pending_background_errors(
                    owner,
                    errors.as_deref_mut(),
                ) {
                    local_did = true;
                }
            });
            did |= local_did;
        }
    }
    did
}

// ── 分派单点（Tcl_DoOneEvent 律）───────────────────────────────

/// 通道就绪事件入队（泵送区收集面调用——就绪时**入队**而非当场跨
/// interp 派发）。`dir`/`chan` 语义见 [`EventKind::Channel`]。
#[allow(dead_code)]
pub(crate) fn enqueue_channel_event(
    interp: &mut Interp,
    chan: String,
    dir: Option<u8>,
    invocation: String,
) -> u64 {
    schedule_event(
        interp,
        0,
        invocation,
        false,
        0,
        0,
        EventKind::Channel { chan, dir },
    )
}

/// 从线程队列把到期事件取成快照批（X13/timer-5.1/8.3：仅到期者——
/// 未到期项留队列）。通道就绪事件由泵送区**已经入队**——一并入批
/// （fire_at = 0 先行，与旧「泵送先于计时器」同序；通道事件非 idle
/// 事件——update idletasks 不泵，既钉形）。
fn take_due_batch(idle_only: bool, now: u64) {
    EVENT_LOOP.with(|el| {
        let mut el = el.borrow_mut();
        let (due, rest): (Vec<OwnedEvent>, Vec<OwnedEvent>) = std::mem::take(&mut el.queue)
            .into_iter()
            .partition(|ev| match ev.kind {
                EventKind::After => {
                    if idle_only {
                        ev.is_idle
                    } else {
                        ev.is_idle || ev.fire_at_ms <= now
                    }
                }
                EventKind::Channel { .. } => !idle_only,
            });
        el.queue = rest;
        // 重入泵送（事件处理器内 update/vwait——io-54.1 递归事件环钉
        // 形）：合并进在途批（外层趟的未派发残余保序留存，两级一并按
        // (fire_at, id) 序取——嵌套环必须吃得到本环新到事件）。
        if let Some(existing) = el.batch.take() {
            let mut merged = due;
            merged.extend(existing);
            merged.sort_by(|a, b| a.fire_at_ms.cmp(&b.fire_at_ms).then(a.id.cmp(&b.id)));
            el.batch = Some(merged);
        } else {
            el.batch = Some(due);
        }
    })
}

/// 快照批收尾：残余与趟内新增归并回队列（fire_at, id 序保持触发序）。
fn requeue_batch() {
    EVENT_LOOP.with(|el| {
        let mut el = el.borrow_mut();
        if let Some(left) = el.batch.take() {
            el.queue.extend(left);
            el.queue
                .sort_by(|a, b| a.fire_at_ms.cmp(&b.fire_at_ms).then(a.id.cmp(&b.id)));
        }
    })
}

fn batch_pick(idle_only: bool, now: u64) -> Option<OwnedEvent> {
    EVENT_LOOP.with(|el| {
        let mut el = el.borrow_mut();
        let b = el.batch.as_mut()?;
        let idx = b
            .iter()
            .enumerate()
            .filter(|(_, ev)| match ev.kind {
                EventKind::After => {
                    if idle_only {
                        ev.is_idle
                    } else {
                        ev.is_idle || ev.fire_at_ms <= now
                    }
                }
                EventKind::Channel { .. } => !idle_only,
            })
            .min_by_key(|(_, ev)| ev.fire_at_ms)
            .map(|(i, _)| i)?;
        Some(b.remove(idx))
    })
}

/// 在所有者上触发一个事件（本/跨 interp 同一体）。返回是否错误。
fn fire_owned(owner: &mut Interp, ev: &OwnedEvent, mut errors: Option<&mut Vec<String>>) -> bool {
    let suffix = match ev.kind {
        EventKind::After => Some("\n    (\"after\" script)"),
        EventKind::Channel { .. } => None,
    };
    let errored =
        super::commands::event::fire_event_script(owner, &ev.script, suffix, errors.as_deref_mut());
    if errored {
        if let EventKind::Channel { chan, dir } = &ev.kind {
            // 错误触发一次即摘除对应方向处理器（9.1 per-表项钉形；
            // accept 无摘除面）。
            if let Some(entry) = owner.channels.handlers_get_mut(chan) {
                match dir {
                    Some(1) => entry.read.clear(),
                    Some(2) => entry.write.clear(),
                    _ => {}
                }
            }
        }
    }
    errored
}

/// 分派单点：消费一批到期事件，逐个在所有者 interp 上求值、回队列
/// （oracle Tcl_DoOneEvent/AfterProc：事件回调在其所有者语境
/// TCL_EVAL_GLOBAL 求值；recursionlimit 以所有者裁决）。任意时刻只
/// 求值一个事件、不重入其它解释器求值路径。
///
/// 跨 interp 事件：句柄解析（树根 + 名字链 + InterpId 合缝）→
/// with_child 式摘出求值（interp_cmd 的既有指针纪律）；解析失败 =
/// 亡 interp / 句柄失效 → 事件自弃（Tcl_InterpDeleted 律），不计
/// 触发。
pub(crate) fn process_events(
    interp: &mut Interp,
    idle_only: bool,
    mut errors: Option<&mut Vec<String>>,
    stop_on_hit: bool,
) -> Result<usize> {
    let now = now_ms(interp);
    let mut fired = 0usize;

    take_due_batch(idle_only, now);
    loop {
        let Some(ev) = batch_pick(idle_only, now) else {
            break;
        };

        // 本 interp 快路径（所有者 = 调用者）。通道事件在席复核：同趟
        // 更早求值的事件可能已把通道关掉（close 面——静默跳过，与旧
        // 泵的逐触发 contains 复核同律）。
        if ev.owner.id == interp.id {
            if let EventKind::Channel { chan, .. } = &ev.kind {
                if !interp.channels.contains(chan) {
                    continue;
                }
            }
            fired += 1;
            fire_owned(interp, &ev, errors.as_deref_mut());
            // A vwait whose variable just changed returns after this one
            // event; remaining batch events stay queued for the next
            // vwait/update (tclsh Tcl_DoOneEvent loop semantics —
            // socket-3.2's three sequential vwaits).
            if stop_on_hit && stop_fired(interp) {
                // Tcl TimerHandlerEventProc drains all timers/idle callbacks
                // due at the service instant before vwait observes the stop;
                // only a channel event stops the batch immediately.
                let more_after = matches!(ev.kind, EventKind::After)
                    && EVENT_LOOP.with(|el| {
                        el.borrow().batch.as_ref().is_some_and(|b| {
                            b.iter().any(|x| {
                                matches!(x.kind, EventKind::After)
                                    && if idle_only {
                                        x.is_idle
                                    } else {
                                        x.is_idle || x.fire_at_ms <= now
                                    }
                            })
                        })
                    });
                if !more_after {
                    break;
                }
            }
            continue;
        }

        // 跨 interp：句柄解析（通道事件分派前另有在席复核——见下）。
        let Some(_owner_ptr) = resolve_owner(interp, &ev.owner) else {
            // 亡 interp / 句柄失效：事件自弃（Tcl_InterpDeleted 律）。
            continue;
        };
        let cur_ptr = interp as *const Interp as *mut Interp;
        let root = super::commands::interp_cmd::chain_top_ptr(cur_ptr);
        let mut exited: Option<i32> = None;
        // SAFETY: root 是本调用 interp 所属树（或其自身）的树根——
        // 本调用帧活着则树活着（interp_cmd 指针纪律注）。求值经
        // with_child 摘出所有者（含 owner == 根时直呼 f——空链），
        // 求值期不重入其它解释器求值路径（分派单点）。
        let root_mut = unsafe { &mut *root };
        let wc_result =
            super::commands::interp_cmd::with_child_names(root_mut, &ev.owner.path, |owner| {
                // 通道事件在席复核：入队→分派之间通道可能已被关
                // （close 面——静默跳过）。
                if let EventKind::Channel { chan, .. } = &ev.kind {
                    if !owner.channels.contains(chan) {
                        return;
                    }
                }
                fired += 1;
                fire_owned(owner, &ev, errors.as_deref_mut());
                // X13/io.test：事件处理器内的 `exit` = 终止进程（tclsh
                // 律）——跨 interp 边界同样上抛（挂 owner 的 pending_exit
                // 由本泵出场收口）。
                if let Some(code) = owner.pending_exit.take() {
                    exited = Some(code);
                }
            });
        // with_child 解析在分派前已过句柄合缝（resolve_owner）；此处的
        // Err 只剩重命名竞态面——事件按句柄失效自弃（不计数）。
        let _ = wc_result;
        if let Some(code) = exited {
            return Err(crate::error::Error::exit(Some(code)));
        }
        if stop_on_hit && stop_fired(interp) {
            break;
        }
    }
    requeue_batch();
    let has_due = EVENT_LOOP.with(|el| {
        let el = el.borrow();
        el.queue.iter().any(|ev| match ev.kind {
            EventKind::After => {
                if idle_only {
                    ev.is_idle
                } else {
                    ev.is_idle || ev.fire_at_ms <= now
                }
            }
            EventKind::Channel { .. } => !idle_only,
        })
    });
    if !has_due
        && !(stop_on_hit && stop_fired(interp))
        && drain_bg_idle(interp, errors.as_deref_mut())
    {
        fired += 1;
    }

    Ok(fired)
}

// ── 测试 ───────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use crate::interp::Interp;

    #[test]
    fn ids_are_thread_global_across_interps() {
        let mut m = Interp::new();
        let mid = m.eval("after 100000 {set a 1}").unwrap();
        let mut c = Interp::new();
        let cid = c.eval("after 100000 {set b 1}").unwrap();
        assert_ne!(mid.as_str(), cid.as_str(), "after#id 计数器 = 线程级");
    }

    #[test]
    fn cancel_by_script_is_interp_local() {
        let mut m = Interp::new();
        let mut c = Interp::new();
        c.eval("after 100000 {set b 1}").unwrap();
        m.eval("after cancel {set b 1}").unwrap();
        assert_eq!(c.eval("llength [after info]").unwrap().as_str(), "1");
        c.eval("after cancel {set b 1}").unwrap();
        assert_eq!(c.eval("llength [after info]").unwrap().as_str(), "0");
    }

    #[test]
    fn info_view_is_per_interp() {
        let mut m = Interp::new();
        let mut c = Interp::new();
        let cid = c.eval("after 100000 {set b 1}").unwrap();
        let mid = m.eval("after 100000 {set a 1}").unwrap();
        assert!(!m
            .eval("after info")
            .unwrap()
            .as_str()
            .contains(cid.as_str()));
        assert!(m
            .eval("after info")
            .unwrap()
            .as_str()
            .contains(mid.as_str()));
        assert!(c
            .eval("after info")
            .unwrap()
            .as_str()
            .contains(cid.as_str()));
        // 查他人 id = 事件不存在（assocPtr 视图律）。
        assert!(m.eval(&format!("after info {}", cid.as_str())).is_err());
    }
}
