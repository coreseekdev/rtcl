//! mem_epoch 区域分配器（per-epoch arena，窄区首期形）。
//!
//! 设计权威 = `specs/region-arena-census.md`（普查/设计批产出）：
//! 候选 A——命令分派子区栈，`Result<Value>` 回栈处为唯一热提升漏斗；
//! 箱恒堆窄区首期形（`ValueInner`/FREELIST/VmPool/frame_pool 全不动，
//! 仅 >16B 新鲜字节缓冲归区 bump）；ownership 位判别
//! （`ValueInner.tip280_flags` bit5 = `REGION_PAYLOAD`）。
//!
//! 回收模型：区块 = 单块连续缓冲（native 1 MiB / wasm32 64 KiB——
//! 开放问题 6 定参），分配 = bump 指针推进，回收 = 整区回卷（指针
//! 重置，零逐对象记账）。帧栈嵌套于命令分派边界：
//!
//! - **enter**（`region_frame_enter`）：三个漏斗簇（`eval.rs
//!   ::dispatch_values`、`vm_exec.rs::dispatch_site` 三命中臂、
//!   `vm_exec.rs::dispatch_call` 命中臂）+ 脚本边界（`eval()` 入口）
//!   各计一层。**惰性真帧**：命令体首次区分配时才真推帧（`alloc`
//!   面惰性推）——非分配分派（fib/expr/incr 的算术与常量面）只付
//!   两个 Cell 计数（~2ns），分派密度敏感的微基准（fib24/tip280）
//!   由此守住约束③。
//! - **settle Ok**（`funnel_settle` Ok 臂）：结果提升（
//!   `promote_if_region`）+ 本层推入的真帧回卷到 mark（连同其上
//!   一切内层帧——内层 Err 冻结帧一并丢弃）。
//! - **settle Err**：错误 Value 载荷提升（`Error::ControlFlow.value`
//!   ——面向全部传播帧统一收口，比 census §4.3 的「捕获点提升」更
//!   保守：在飞错误零区引用，冻结帧成为纯垃圾）+ 本层真帧冻结
//!   （不回卷）。冻结帧由祖先 Ok 回卷或脚本边界清场丢弃。
//! - **脚本边界**（`eval()` 入口记 `region_depth()` 基线、出口
//!   `region_truncate_to`）：清场全部剩余帧——漏斗 Err 臂已把载荷
//!   提升，冻结帧是纯垃圾；unwind_subs / 字节码体 truncate_regions
//!   的错误展开路径不存在子区提前回卷点（开放问题 1/5 的收口）。
//! - **驻留块**：整栈清空时块与游标原位保留（refs=0 活块），下一
//!   次漏斗推帧零成本复用——顶层 eval 退出不重分配整块（census R6
//!   单块复用形；实测修复过 48 MiB/启动 的块churn）。
//! - **不变式**（census §5.4）：I1 箱恒堆、I2 区箱 rc 照常记账（窄区
//!   形箱在堆，会计不改——比 census 预言的「区内免记账」更保守，行为
//!   等价）、I3 视图/冻结恒堆（`freeze_str_for_view` 区源先拷出）、
//!   I4 冻结帧载荷均已提升方可丢弃、I5 双引擎对称（同一 `funnel_settle`
//!   收口）、I6 单线程（owner 线程 debug assert + thread_local）。
//!
//! 命名避让（census §0）：内存代 = `mem_epoch`；既有 `Region`（字节码
//! 体区域）与 `tier1_epoch`（编译失效代）不动、不复用。

use std::cell::Cell;
use std::cell::RefCell;
use std::thread::ThreadId;

/// 区块字节（native 1 MiB；wasm32 linear memory 不回缩——区块复用同样
/// 不还 OS，但峰值敏感（census R3）取 64 KiB）。
#[cfg(target_arch = "wasm32")]
const REGION_BLOCK_BYTES: usize = 64 * 1024;
#[cfg(not(target_arch = "wasm32"))]
const REGION_BLOCK_BYTES: usize = 1024 * 1024;

/// 单次区分配上限：越限回退堆档（区是优化不是正确性依赖——census
/// §5.3「分配失败必须回退，不得 panic」）。单命令装配量远低于此；
/// 超限即巨型串，堆档更优。
const REGION_MAX_ALLOC: usize = REGION_BLOCK_BYTES / 4;

/// 区块：单块连续缓冲。生命周期 = 引用它的帧全部消亡（refs 归零时
/// 墓碑化：内存释放、槽位入 `free_slots` 复用——blocks 表规模 =
/// 峰值并发块数，不随分派次数增长）。条目**永不移动**——帧内的块
/// 下标恒定，载荷指针绝不悬挂到 moved 内存。
struct RegionBlock {
    ptr: std::ptr::NonNull<u8>,
    #[cfg(debug_assertions)]
    size: usize,
}

impl Drop for RegionBlock {
    fn drop(&mut self) {
        // SAFETY: ptr 由 `alloc_block` 以 layout(REGION_BLOCK_BYTES, 8)
        // 取得；Drop 仅在引用计数归零（无帧指向其中载荷）且非驻留块时
        // 触发。
        unsafe {
            #[cfg(debug_assertions)]
            let size = self.size;
            #[cfg(not(debug_assertions))]
            let size = REGION_BLOCK_BYTES;
            std::alloc::dealloc(
                self.ptr.as_ptr(),
                std::alloc::Layout::from_size_align_unchecked(size, 8),
            );
        }
    }
}

/// 区帧：一次命令分派（或脚本边界）的区窗口。
struct RegionFrame {
    /// 所属区块下标（usize::MAX = 区块分配失败的哑帧——分配面照常
    /// 回退堆档，配平不受影响）。
    block: usize,
    /// 本帧出生时的 bump 偏移（回卷落点）。
    mark: usize,
    /// 推入本帧前的游标（块, 偏移）——跨块推帧（新块 mark=0）时
    /// 回卷必须回到父块游标，不能拿本帧 block/mark 猜。
    prev_block: usize,
    prev_off: usize,
    /// Err 臂冻结（census I4：在飞错误出生子区不回卷）。
    frozen: bool,
}

/// mem_epoch 区状态（thread_local，单线程解释器的区栈）。
pub(crate) struct MemEpoch {
    /// 区块表：Some = 活块（含 refs=0 的驻留块）；None = 墓碑（内存已
    /// 释放，下标经 `free_slots` 复用）。
    blocks: Vec<Option<RegionBlock>>,
    /// 每块的存活帧引用数；归零 = 墓碑化或驻留（整栈空时驻留）。
    block_refs: Vec<u32>,
    frames: Vec<RegionFrame>,
    /// 当前 bump 游标（栈顶帧的 block；usize::MAX = 无效/哑帧）。
    cur_block: usize,
    cur_off: usize,
    /// 活块计数（墓碑/分配 O(1) 配平——禁扫表，热径纪律）。
    alive_blocks: usize,
    /// 墓碑槽位表（alloc 复用）。
    free_slots: Vec<usize>,
    /// 区代计数（每次回卷/清场推进——与编译代 `tier1_epoch` 无关）。
    /// 报告口径：与统计面一起在区单测断言（`mem_epoch` 计数与区代绑定
    /// ——census §0 命名避让要求）。
    #[allow(dead_code)]
    epoch: u64,
    /// 统计面（报告口径；release 只增计数器，热径一个 add；区单测断言）。
    #[allow(dead_code)]
    pub(crate) stat_bumps: u64,
    #[allow(dead_code)]
    pub(crate) stat_bytes: u64,
    #[allow(dead_code)]
    pub(crate) stat_fallbacks: u64,
    #[allow(dead_code)]
    pub(crate) stat_rewinds: u64,
    #[allow(dead_code)]
    pub(crate) stat_freezes: u64,
    /// 单线程前提（census I6）。
    owner: ThreadId,
}

impl MemEpoch {
    fn new() -> Self {
        MemEpoch {
            blocks: Vec::new(),
            block_refs: Vec::new(),
            frames: Vec::new(),
            cur_block: usize::MAX,
            cur_off: 0,
            alive_blocks: 0,
            free_slots: Vec::new(),
            epoch: 0,
            stat_bumps: 0,
            stat_bytes: 0,
            stat_fallbacks: 0,
            stat_rewinds: 0,
            stat_freezes: 0,
            owner: std::thread::current().id(),
        }
    }

    fn assert_owner(&self) {
        debug_assert_eq!(
            std::thread::current().id(),
            self.owner,
            "区栈跨线程使用（census I6）"
        );
    }

    /// 当前游标块是否有效（活块；含 refs=0 的驻留块）。
    fn cur_block_live(&self) -> bool {
        self.cur_block < self.blocks.len() && self.blocks[self.cur_block].is_some()
    }

    /// 取一块（槽位复用 > 常驻复活 > 新分配）。`false` = 分配失败
    /// （调用方回退堆档——区是优化不是正确性依赖）。
    fn take_block(&mut self) -> bool {
        if let Some(slot) = self.free_slots.pop() {
            let blk = match self.alloc_block_fresh() {
                Some(blk) => blk,
                None => return false,
            };
            self.blocks[slot] = Some(blk);
            self.block_refs[slot] = 0;
            self.cur_block = slot;
            self.cur_off = 0;
            self.alive_blocks += 1;
            return true;
        }
        // SAFETY: layout 常量；null 视作分配失败（调用方回退堆档）。
        let layout = std::alloc::Layout::from_size_align(REGION_BLOCK_BYTES, 8)
            .expect("region block layout");
        let raw = unsafe { std::alloc::alloc(layout) };
        let Some(p) = std::ptr::NonNull::new(raw) else {
            return false;
        };
        self.blocks.push(Some(RegionBlock {
            ptr: p,
            #[cfg(debug_assertions)]
            size: REGION_BLOCK_BYTES,
        }));
        self.block_refs.push(0);
        self.cur_block = self.blocks.len() - 1;
        self.cur_off = 0;
        self.alive_blocks += 1;
        true
    }

    /// 新块分配。`None` = 分配失败（调用方回退堆档）。
    fn alloc_block_fresh(&mut self) -> Option<RegionBlock> {
        // SAFETY: layout 常量；null 视作分配失败。
        let layout = std::alloc::Layout::from_size_align(REGION_BLOCK_BYTES, 8)
            .expect("region block layout");
        let raw = unsafe { std::alloc::alloc(layout) };
        let p = std::ptr::NonNull::new(raw)?;
        Some(RegionBlock {
            ptr: p,
            #[cfg(debug_assertions)]
            size: REGION_BLOCK_BYTES,
        })
    }

    /// bump 分配（含 align 对齐推进）。`None` = 栈顶冻结 / 越限 /
    /// 游标块无效——调用方一律回退堆档。
    fn bump(&mut self, len: usize, align: usize) -> Option<std::ptr::NonNull<u8>> {
        self.assert_owner();
        debug_assert!(align.is_power_of_two() && align <= 8);
        if len == 0 || len > REGION_MAX_ALLOC {
            self.stat_fallbacks += 1;
            return None;
        }
        match self.frames.last() {
            Some(t) if !t.frozen => {}
            _ => {
                // Err 在飞冻结帧——后续分配落堆档。
                self.stat_fallbacks += 1;
                return None;
            }
        }
        if !self.cur_block_live() {
            self.stat_fallbacks += 1;
            return None;
        }
        let (b, off) = (self.cur_block, self.cur_off);
        let aligned = off + (align - (off & (align - 1))) % align;
        if aligned + len > REGION_BLOCK_BYTES {
            // 本帧窗口内不换块（换块会让旧帧的回卷点跨块）——回退堆。
            self.stat_fallbacks += 1;
            return None;
        }
        self.cur_off = aligned + len;
        self.stat_bumps += 1;
        self.stat_bytes += len as u64;
        let base = self.blocks[b].as_ref().expect("live block").ptr.as_ptr();
        // SAFETY: aligned+len ≤ 块大小，指针在活块内。
        Some(std::ptr::NonNull::new(unsafe { base.add(aligned) })?)
    }

    /// 区间判别（census §5.1 方案②——作 ownership 位的 debug 交叉
    /// 验证：位 1 ⇔ 指针落在某个活帧窗口内）。
    #[cfg(debug_assertions)]
    fn ptr_in_live_frames(&self, p: *const u8, len: usize) -> bool {
        self.frames.iter().any(|f| {
            if f.block >= self.blocks.len() {
                return false;
            }
            let Some(b) = &self.blocks[f.block] else {
                return false;
            };
            let base = b.ptr.as_ptr();
            let start = base.wrapping_add(f.mark);
            let end = base.wrapping_add(self.cur_off.max(f.mark));
            p >= start && unsafe { p.add(len) } <= end
        })
    }

    /// 墓碑化块 b（refs 归零时）。游标若正指它则失效。**整栈空形 =
    /// 驻留**：块保持活（refs=0）、游标原位——下一次漏斗推帧零成本
    /// 复用（常驻 ≤1 块，census R6 单块复用形）；否则释放内存并回收
    /// 槽位。O(1)——活块数走 `alive_blocks` 计数，不扫表（热径纪律：
    /// 本函数每次顶层分派回卷都会走到）。
    fn tombstone_block(&mut self, b: usize) {
        self.block_refs[b] = 0;
        if self.frames.is_empty() {
            // 驻留：游标归零（全栈空 = 全部载荷已提升——新帧从 0 起）。
            self.cur_block = b;
            self.cur_off = 0;
            return;
        }
        let block = self.blocks[b].take();
        self.alive_blocks -= 1;
        self.free_slots.push(b);
        if self.cur_block == b {
            self.cur_block = usize::MAX;
        }
        drop(block);
    }

    /// 真帧推入（惰性——首次区分配触发）。返回帧 id。
    fn push_frame(&mut self) -> usize {
        self.assert_owner();
        // 复用游标块（活块含驻留、有余量）——嵌套命令共享一块；冻结帧
        // 之上也继续同块 bump（回卷纪律：回卷只到自身 mark，永不下穿
        // 冻结帧的 mark）。块满/无效时取新块。
        let block_ok = self.cur_block_live() && self.cur_off + 64 <= REGION_BLOCK_BYTES;
        let prev_block = self.cur_block;
        let prev_off = self.cur_off;
        if !block_ok && !self.take_block() {
            // 区块分配失败：压哑帧（block = usize::MAX）——分配面按游标
            // 无效自动回退堆档；回卷/清场照常配平。
            let id = self.frames.len();
            self.frames.push(RegionFrame {
                block: usize::MAX,
                mark: 0,
                prev_block,
                prev_off,
                frozen: false,
            });
            return id;
        }
        self.block_refs[self.cur_block] += 1;
        let id = self.frames.len();
        self.frames.push(RegionFrame {
            block: self.cur_block,
            mark: self.cur_off,
            prev_block,
            prev_off,
            frozen: false,
        });
        id
    }

    /// 弹栈顶真帧并回卷到其 mark（Ok 臂——惰性推帧律下推帧者恒为
    /// 栈顶者；其上无帧）。
    fn pop_frame_top(&mut self) {
        self.assert_owner();
        let Some(f) = self.frames.pop() else {
            return;
        };
        if f.block != usize::MAX {
            let n = self.block_refs[f.block] - 1;
            self.block_refs[f.block] = n;
            if n == 0 {
                self.tombstone_block(f.block);
            }
            // 回卷到推入本帧前的游标：同块时 = 本帧 mark（祖先已分配
            // 终点）；跨块推帧时 = 父块的 prev_off（本帧 mark=0 不能
            // 代表父块余量）。frames 已空时驻留分支已把游标置块首。
            if !self.frames.is_empty() {
                if f.prev_block != usize::MAX
                    && self.blocks.get(f.prev_block).is_some_and(|b| b.is_some())
                {
                    self.cur_block = f.prev_block;
                    self.cur_off = f.prev_off;
                } else if let Some(top) = self.frames.last() {
                    if top.block != usize::MAX
                        && self.blocks.get(top.block).is_some_and(|b| b.is_some())
                    {
                        self.cur_block = f.block;
                        self.cur_off = f.mark;
                    } else {
                        self.cur_block = usize::MAX;
                        self.cur_off = 0;
                    }
                }
            }
        } else if !self.frames.is_empty() {
            if f.prev_block != usize::MAX
                && self.blocks.get(f.prev_block).is_some_and(|b| b.is_some())
            {
                self.cur_block = f.prev_block;
                self.cur_off = f.prev_off;
            } else {
                self.cur_block = usize::MAX;
                self.cur_off = 0;
            }
        } else {
            self.cur_block = usize::MAX;
        }
        self.stat_rewinds += 1;
        self.epoch += 1;
    }

    /// 冻结栈顶真帧（Err 臂——census I4）。
    fn freeze_frame_top(&mut self) {
        self.assert_owner();
        if let Some(f) = self.frames.last_mut() {
            if !f.frozen {
                f.frozen = true;
                self.stat_freezes += 1;
            }
        }
    }

    /// 清场基线之上的全部帧（脚本边界——载荷已在漏斗 Err 臂提升）。
    /// 自顶向下弹；每弹一帧配平块引用（末帧的驻留/墓碑由 tombstone
    /// 的整栈空分支决定）。
    fn truncate_above(&mut self, depth: usize) {
        self.assert_owner();
        let before = self.frames.len();
        if before <= depth {
            // 无帧可弹：**不得**触碰游标——eval_with_cl 脚本边界常以
            // base=当前深度调用；重置 cur_off 会丢弃仍活外层命令帧已
            // 分配载荷（REGION_PAYLOAD 位残留→悬空提升/巨量分配）。
            return;
        }
        let mut rewind: Option<(usize, usize)> = None;
        while self.frames.len() > depth {
            let Some(f) = self.frames.pop() else {
                break;
            };
            if f.block != usize::MAX {
                let n = self.block_refs[f.block] - 1;
                self.block_refs[f.block] = n;
                if n == 0 {
                    self.tombstone_block(f.block);
                }
            }
            // 多层弹出：最终游标 = 最浅弹出帧的回卷点（后写覆盖）。
            rewind = Some((f.prev_block, f.prev_off));
        }
        if self.frames.is_empty() {
            // 栈空：末帧 tombstone 已置驻留（cur_block=块, off=0）；哑帧
            // /全块释放场景由 tombstone 的 cur_block=MAX 兜底。
            self.epoch += 1;
            return;
        }
        if let Some((pb, po)) = rewind {
            if pb != usize::MAX && self.blocks.get(pb).is_some_and(|b| b.is_some()) {
                self.cur_block = pb;
                self.cur_off = po;
            } else if let Some(top) = self.frames.last() {
                if top.block != usize::MAX
                    && self.blocks.get(top.block).is_some_and(|b| b.is_some())
                {
                    self.cur_block = top.block;
                    self.cur_off = top.mark;
                } else {
                    self.cur_block = usize::MAX;
                    self.cur_off = 0;
                }
            }
        }
        self.epoch += 1;
    }
}

thread_local! {
    static MEM_EPOCH: RefCell<MemEpoch> = RefCell::new(MemEpoch::new());
    /// 快速柄（单线程纪律下的热径直访）：首次使用取 thread_local
    /// MemEpoch 的裸指针并缓存——分派漏斗每次 enter/settle 免去
    /// try_with 的动态 TLS 探测与 RefCell 借用。安全论证：解释器单
    /// 线程（census I6，Value/Interp 均 !Send），柄不跨线程；MemEpoch
    /// 仅 region.rs 触达，且各入口互不嵌套持有 &mut——重入只发生在
    /// 入口返回后（命令体执行介于 enter 与 settle 之间）。debug 下
    /// owner 断言保持。
    static MEM_EPOCH_FAST: Cell<*mut MemEpoch> = const { Cell::new(std::ptr::null_mut()) };
    /// 惰性帧记账（候选 A 热径形态）：FRAME_OPEN = 已 enter 未 settle
    /// 的漏斗层数；FRAME_PUSHED_AT = 当前未回卷真帧在第几层 enter 时
    /// 因首次区分配而推入（0 = 尚无真帧）。非分配分派（fib/expr/incr
    /// 面的算术与常量）只付两个 Cell 计数。
    static FRAME_OPEN: Cell<usize> = const { Cell::new(0) };
    static FRAME_PUSHED_AT: Cell<usize> = const { Cell::new(0) };
}

/// 快速柄获取（首次 lazy；TLS 已亡时 null——回退堆档/无帧语义）。
#[inline]
fn epoch_fast() -> *mut MemEpoch {
    let p = MEM_EPOCH_FAST.get();
    if !p.is_null() {
        return p;
    }
    MEM_EPOCH
        .try_with(|m| {
            let p = m.as_ptr();
            MEM_EPOCH_FAST.set(p);
            p
        })
        .unwrap_or(std::ptr::null_mut())
}

fn with_epoch<R>(f: impl FnOnce(&mut MemEpoch) -> R) -> Option<R> {
    let p = epoch_fast();
    if p.is_null() {
        return None;
    }
    // SAFETY: 单线程 + 各入口不嵌套持有 &mut（见 MEM_EPOCH_FAST 注）。
    Some(f(unsafe { &mut *p }))
}

/// 漏斗入（census §4.1 族 1——结果漏斗推点）：只记层数，真帧惰性
/// （命令体首次区分配时由 [`region_alloc_bytes`] 推入）。
#[inline]
pub(crate) fn region_frame_enter() {
    FRAME_OPEN.with(|c| c.set(c.get() + 1));
}

/// 区是否可供分配（活动真帧存在且未冻结；区单测与报告面用）。
#[inline]
#[allow(dead_code)]
pub(crate) fn region_active() -> bool {
    with_epoch(|m| matches!(m.frames.last(), Some(t) if !t.frozen)).unwrap_or(false)
}

/// bump 分配 `len` 字节（align ≤ 8）。`None` = 回退堆档（无漏斗语境/
/// 冻结/越限/区块耗尽——区是优化不是正确性依赖）。漏斗语境的首次
/// 分配在此惰性推真帧（FRAME_OPEN > 0 且尚无本链真帧）。
#[inline]
pub(crate) fn region_alloc_bytes(len: usize, align: usize) -> Option<std::ptr::NonNull<u8>> {
    if len == 0 {
        return None;
    }
    // 惰性真帧：层数 > 0 且本链尚无真帧 ⇒ 推入（PA = 当前层数——内层
    // 分配随之落本帧，内层 settle 因 PA ≠ OPEN 不回卷，由推帧层统一
    // 回卷——全部内层结果已在各自 settle Ok 臂提升）。
    FRAME_OPEN.with(|o| {
        if o.get() != 0 {
            FRAME_PUSHED_AT.with(|p| {
                if p.get() == 0 {
                    if let Some(id) = with_epoch(|m| m.push_frame()) {
                        p.set(o.get());
                        let _ = id;
                    }
                }
            });
        }
    });
    with_epoch(|m| m.bump(len, align)).flatten()
}

/// ownership 位的 debug 交叉验证（census §5.1 方案②）：指针（及长度）
/// 是否落在活帧窗口内。release 下恒真——调用面在 `debug_assert!` 内
/// （表达式仍需可编译，函数体恒真零成本）。
#[cfg(debug_assertions)]
pub(crate) fn region_ptr_live(p: *const u8, len: usize) -> bool {
    with_epoch(|m| m.ptr_in_live_frames(p, len)).unwrap_or(false)
}

/// release 形（见上）。
#[cfg(not(debug_assertions))]
pub(crate) fn region_ptr_live(_p: *const u8, _len: usize) -> bool {
    true
}

/// 当前真帧栈深（脚本边界入口记基线用）。
pub(crate) fn region_depth() -> usize {
    let p = epoch_fast();
    if p.is_null() {
        return 0;
    }
    // SAFETY: 单线程 + 无嵌套持有（见 MEM_EPOCH_FAST 注）。
    unsafe { (*p).frames.len() }
}

/// 脚本边界清场：丢弃 `depth` 之上的全部真帧（冻结帧一并——其载荷已
/// 在漏斗 Err 臂提升）。`depth` = 边界入口的 `region_depth()`。
pub(crate) fn region_truncate_to(depth: usize) {
    let p = epoch_fast();
    if p.is_null() {
        return;
    }
    // SAFETY: 单线程 + 无嵌套持有（见 MEM_EPOCH_FAST 注）。
    unsafe { (*p).truncate_above(depth) };
}

/// mem_epoch 区代（报告口径；与编译代 tier1_epoch 无关；区单测断言）。
#[allow(dead_code)]
pub(crate) fn region_epoch() -> u64 {
    with_epoch(|m| m.epoch).unwrap_or(0)
}

// ---------------------------------------------------------------------------
// 漏斗收口（census §4.1 族 1：结果漏斗——双引擎 5 个命中臂/入口共用）
// ---------------------------------------------------------------------------

/// 分派漏斗统一收口（与 [`region_frame_enter`] 配对）：`Ok` 臂 = 结果
/// 提升 + 本层真帧回卷；`Err` 臂 = 错误 Value 载荷提升 + 真帧冻结
/// （census I4——在飞错误零区引用，冻结帧由祖先回卷或脚本边界清场
/// 丢弃）。真帧归属律：`FRAME_PUSHED_AT == FRAME_OPEN` ⇒ 本层 enter
/// 之后推入的真帧待本层回卷（内层已配平；推帧层恒为栈顶——惰性律）。
#[inline]
pub(crate) fn funnel_settle(
    r: Result<crate::value::Value, crate::error::Error>,
) -> Result<crate::value::Value, crate::error::Error> {
    let mine = FRAME_OPEN.get() != 0 && FRAME_PUSHED_AT.get() == FRAME_OPEN.get();
    match r {
        Ok(mut v) => {
            v.promote_if_region();
            if mine {
                with_epoch(|m| m.pop_frame_top());
                FRAME_PUSHED_AT.set(0);
            }
            FRAME_OPEN.with(|c| c.set(c.get() - 1));
            Ok(v)
        }
        Err(mut e) => {
            e.promote_region_payloads();
            if mine {
                with_epoch(|m| m.freeze_frame_top());
                FRAME_PUSHED_AT.set(0);
            }
            FRAME_OPEN.with(|c| c.set(c.get() - 1));
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::Value;

    /// 漏斗 settle 助手（测试已显式 enter——只 settle，勿对称 enter：
    /// 惰性律下 PA==OPEN 判定依赖 enter/settle 严格配对）。
    fn settle_ok(v: Value) -> Value {
        funnel_settle(Ok(v)).expect("ok")
    }

    /// 基本生命周期：enter → 区 bump 构造 → 提升（字节逐字节一致）→
    /// settle 回卷后堆副本完好。
    #[test]
    fn region_push_alloc_promote_pop() {
        let base = region_depth();
        region_frame_enter();
        let s = "a_tcl_string_longer_than_sixteen_bytes_for_sure!!";
        let v = Value::from_str_fresh(s);
        assert!(v.is_region_payload(), "活动区帧内 >16B 新鲜串应落区");
        let mut promoted = v;
        promoted.promote_if_region();
        assert!(!promoted.is_region_payload(), "提升后位清");
        assert_eq!(promoted.as_str(), s);
        assert_eq!(promoted.char_len(), s.chars().count());
        let promoted = settle_ok(promoted);
        assert_eq!(region_depth(), base);
        // 回卷后堆副本不受影响（I4）。
        assert_eq!(promoted.as_str(), s);
    }

    /// 无漏斗语境：from_str_fresh 回退堆档（区是优化不是正确性依赖）。
    #[test]
    fn fresh_without_frame_falls_back_heap() {
        let base = region_depth();
        region_truncate_to(base);
        let s = "no_active_region_frame_here_at_all_ok!!";
        let v = Value::from_str_fresh(s);
        assert!(!v.is_region_payload(), "无语境应回退堆档");
        assert_eq!(v.as_str(), s);
    }

    /// Err 冻结臂：内层 Err settle 冻结其真帧（I4 不回卷）；外层后续
    /// 分配推新真帧于冻结帧之上（回卷只到自身 mark，永不下穿冻结帧）；
    /// 外层 Ok 回卷自己的帧，冻结帧由脚本边界清场。回卷后不得再读
    /// 区箱（不变式本体）。
    #[test]
    fn freeze_then_parent_pop_discards() {
        let base = region_depth();
        region_frame_enter();
        region_frame_enter();
        let v_inner = Value::from_str_fresh("inner_frame_allocation_yyyyyyyy!");
        assert!(v_inner.is_region_payload());
        // 内层 Err 臂：载荷提升 + 冻结（首分配者 = 内层）。
        let r: Result<Value, crate::error::Error> = Err(crate::error::Error::Msg("boom".into()));
        let Err(_) = funnel_settle(r) else {
            panic!("expect Err")
        };
        // 冻结真帧之上的新语境：分配照常落区（新真帧供给）。
        let late = Value::from_str_fresh("late_allocation_after_freeze_zzzz!");
        assert!(late.is_region_payload(), "冻结帧之上的新真帧照常供给分配");
        // 外层 Ok 臂：回卷自己的帧（冻结帧仍在栈上待清场）。
        let ok_outer = settle_ok(Value::empty());
        assert_eq!(region_depth(), base + 1, "冻结帧待脚本边界清场");
        region_truncate_to(base);
        assert_eq!(region_depth(), base);
        assert_eq!(ok_outer.as_str(), "");
        // 回卷/清场后：提升过的堆副本完好；区箱不再读。
        assert_eq!(late.as_str(), "late_allocation_after_freeze_zzzz!");
        drop(v_inner);
    }

    /// 脚本边界清场：truncate_to 丢弃基线之上的全部帧（含冻结）。
    /// 生产路径 Err 臂已配平漏斗记账；此处直驱记账原语模拟脚本边界
    /// 直清形态。
    #[test]
    fn truncate_to_drains() {
        let base = region_depth();
        region_frame_enter();
        let _v = Value::from_str_fresh("pending_payload_before_drain_aaaa!");
        region_frame_enter();
        let _w = Value::from_str_fresh("pending_payload_before_drain_bbbb!");
        region_truncate_to(base);
        assert_eq!(region_depth(), base);
        // 记账面配平（真帧已清，OPEN/PA 复位）。
        FRAME_OPEN.with(|c| c.set(0));
        FRAME_PUSHED_AT.with(|c| c.set(0));
    }

    /// 区代计数与统计面（mem_epoch 与区代绑定——报告口径在测）。
    #[test]
    fn epoch_and_stats_move() {
        let base = region_depth();
        region_truncate_to(base);
        FRAME_OPEN.with(|c| c.set(0));
        FRAME_PUSHED_AT.with(|c| c.set(0));
        let e0 = region_epoch();
        let (b0, r0) = MEM_EPOCH.with(|m| {
            let m = m.borrow();
            (m.stat_bumps, m.stat_rewinds)
        });
        region_frame_enter();
        let _v = Value::from_str_fresh("epoch_stat_probe_long_enough_xxxxx!");
        let out = settle_ok(Value::empty());
        region_truncate_to(base);
        let _ = out;
        let e1 = region_epoch();
        assert!(e1 > e0, "回卷推进区代");
        let (b1, r1) = MEM_EPOCH.with(|m| {
            let m = m.borrow();
            (m.stat_bumps, m.stat_rewinds)
        });
        assert!(b1 > b0, "bump 计数推进");
        assert!(r1 > r0, "回卷计数推进");
    }

    /// 区箱深克隆（COW 臂）= 堆箱（克隆即提升，census §4.2 表格尾行：
    /// `Clone for ValueInner` 的 heap_str_clone 恒堆 + flags 掩码清位）。
    /// 注意 `Value::clone` 是句柄克隆（同箱 rc+1，区内共享照常——I2），
    /// 深克隆只发生在 heap_make_mut 的 COW 路径。
    #[test]
    fn clone_of_region_box_is_heap() {
        let base = region_depth();
        region_frame_enter();
        let s = "clone_region_box_promotes_to_heap_buffer!!";
        let v = Value::from_str_fresh(s);
        assert!(v.is_region_payload());
        let mut c = v.clone(); // 句柄克隆：同箱共享 rc=2
        assert!(c.is_region_payload());
        assert!(c.append_str_in_place("_app"), "COW 追加应成功");
        assert!(!c.is_region_payload(), "COW 深克隆臂落堆 + 位清");
        assert_eq!(c.as_str(), format!("{s}_app"));
        // 原箱仍区态（区内共享照常记账——I2）。
        assert!(v.is_region_payload());
        assert_eq!(v.as_str(), s);
        let c2 = settle_ok(c);
        region_truncate_to(base);
        // 回卷后：堆克隆完好（区源箱不得再读——不变式本体）。
        assert_eq!(c2.as_str(), format!("{s}_app"));
    }

    /// 行为位随迁：string-type 标记的区箱经漏斗提升后 rep 报告词不变
    /// （representation 面 "string" vs "pure string"——实测回归钉形）。
    #[test]
    fn promote_carries_behavior_flags() {
        let base = region_depth();
        region_frame_enter();
        let v = Value::from_str_fresh("typed_region_string_over_sixteen!");
        v.mark_string_type();
        assert!(v.is_string_typed());
        let out = settle_ok(v);
        assert!(out.is_string_typed(), "提升后 string-type 位随迁");
        region_truncate_to(base);
    }

    /// 变异面提升闸：区箱 append 先拷出（heap_make_mut 收口），
    /// 回卷后值完好。
    #[test]
    fn mutation_promotes_first() {
        let base = region_depth();
        region_frame_enter();
        let mut v = Value::from_str_fresh("mutable_region_string_over_sixteen!");
        assert!(v.is_region_payload());
        v.append_str_in_place("_appended");
        assert!(!v.is_region_payload(), "变异面经 heap_make_mut 提升闸");
        assert_eq!(v.as_str(), "mutable_region_string_over_sixteen!_appended");
        let out = settle_ok(v);
        region_truncate_to(base);
        assert_eq!(out.as_str(), "mutable_region_string_over_sixteen!_appended");
    }

    /// 容器插入咽喉：from_list_cached 提升区箱元素；提升后回卷，列表
    /// 元素逐字节完好（census §4.1 族 3）。
    #[test]
    fn list_insertion_promotes_elements() {
        let base = region_depth();
        region_frame_enter();
        let a = Value::from_str_fresh("list_element_region_aaaaaaaaaaaaaa!");
        let b = Value::from_str_fresh("list_element_region_bbbbbbbbbbbbbb!");
        let lst = Value::from_list(&[a, b]);
        assert!(!lst.is_region_payload(), "列表箱恒堆（I1）");
        // 元素已由 from_list_cached 提升——回卷后读完好。
        let items = lst.as_list_ref().expect("list rep").to_vec();
        let out = settle_ok(lst);
        region_truncate_to(base);
        let _ = out;
        assert_eq!(items[0].as_str(), "list_element_region_aaaaaaaaaaaaaa!");
        assert_eq!(items[1].as_str(), "list_element_region_bbbbbbbbbbbbbb!");
    }

    /// P3 契约 I3：区源不原地冻结——str_view_of 先拷出，视图父恒堆。
    /// 视图字节借自拷出的堆父（回卷后完好）；区源箱不再读（不变式本体）。
    #[test]
    fn view_from_region_source_copies_out() {
        let base = region_depth();
        region_frame_enter();
        let s = "view_source_region_string_over_sixteen_bytes!!";
        let v = Value::from_str_fresh(s);
        let view = v.str_view_of(6, 12);
        region_truncate_to(base);
        // 视图字节来自拷出的堆父——回卷后完好；区源箱不再读。
        assert_eq!(view.as_str(), &s[6..12]);
        drop(v);
    }

    /// 错误载荷提升：漏斗 Err 臂把 ControlFlow.value 提升回堆（在飞
    /// 错误零区引用——§4.3 保守形）。
    #[test]
    fn funnel_err_promotes_payload() {
        let base = region_depth();
        region_frame_enter();
        let payload = Value::from_str_fresh("error_payload_region_value_16b++!");
        assert!(payload.is_region_payload());
        let r: Result<Value, crate::error::Error> = Err(crate::error::Error::ret(Some(payload)));
        let settled = funnel_settle(r);
        region_truncate_to(base);
        let Err(e) = settled else {
            panic!("expect Err")
        };
        let crate::error::Error::ControlFlow { value: Some(v), .. } = e else {
            panic!("expect ControlFlow payload")
        };
        assert!(!v.is_region_payload(), "错误 Value 载荷已提升");
        assert_eq!(v.as_str(), "error_payload_region_value_16b++!");
    }

    /// imm/内联/视图/堆形态穿透（幂等位测零成本）。
    #[test]
    fn passthrough_shapes_untouched() {
        let base = region_depth();
        region_frame_enter();
        let imm = Value::from_int(42);
        let mut x = imm;
        x.promote_if_region();
        assert_eq!(x.as_int(), Some(42));
        let short = Value::from_str("short");
        let mut y = short.clone();
        y.promote_if_region();
        assert_eq!(y.as_str(), "short");
        let big = Value::from_str("heap_born_long_string_over_sixteen!!");
        let mut z = big.clone();
        z.promote_if_region();
        assert_eq!(z.as_str(), "heap_born_long_string_over_sixteen!!");
        let out = settle_ok(z);
        region_truncate_to(base);
        let _ = out;
    }

    /// 惰性帧律：非分配分派（enter 后无区分配）不推真帧——settle 后
    /// 帧栈深不变、PUSHED_AT 归零（fib/expr/incr 热径 ~2 Cell 计数）。
    #[test]
    fn lazy_frame_no_push_without_alloc() {
        let base = region_depth();
        region_frame_enter();
        let heap_v = Value::from_str("heap_born_string_no_region_here!!");
        let out = settle_ok(heap_v);
        assert_eq!(region_depth(), base, "无区分配 ⇒ 无真帧推入");
        assert!(!out.is_region_payload());
    }

    /// 内层嵌套：内层分配的真帧由内层 settle 回卷（PA==OPEN 律），
    /// 外层随后回卷自己的真帧；内层结果提升后不受外层回卷影响。
    #[test]
    fn nested_frames_settle_independently() {
        let base = region_depth();
        region_frame_enter();
        let outer_v = Value::from_str_fresh("outer_alloc_region_value_aaaaaa!");
        region_frame_enter();
        let inner_v = Value::from_str_fresh("inner_alloc_region_value_bbbbbb!");
        let inner_promoted = settle_ok(inner_v);
        assert_eq!(inner_promoted.as_str(), "inner_alloc_region_value_bbbbbb!");
        let outer_promoted = settle_ok(outer_v);
        region_truncate_to(base);
        assert_eq!(outer_promoted.as_str(), "outer_alloc_region_value_aaaaaa!");
    }

    /// 回归（listTypes/clock-ivm 巨量分配根因）：脚本边界
    /// `region_truncate_to(base)` 在 base==当前深度（无帧弹出）时必须
    /// 保持活帧游标不动——此前误重置 cur_off 到 frame.mark，使仍被
    /// 引用的区载荷立刻悬空（后续提升读陈旧/被覆盖头）。
    #[test]
    fn truncate_to_same_depth_preserves_live_cursor() {
        let base = region_depth();
        region_frame_enter();
        let v = Value::from_str_fresh("live_payload_across_eval_boundary_zz!");
        assert!(v.is_region_payload());
        let d = region_depth();
        region_truncate_to(d); // 无帧弹出
                               // 仍可安全提升且字节完好（游标未被回卷）。
        let mut promoted = v;
        promoted.promote_if_region();
        assert_eq!(promoted.as_str(), "live_payload_across_eval_boundary_zz!");
        region_truncate_to(base);
        // 配对复位 FRAME_OPEN/PA（喉管记账由 settle 负责）。
        let _ = settle_ok(Value::empty());
    }

    /// 多层弹出：游标必须回到**最浅弹出帧**的推入前游标，保留祖先
    /// 帧已分配载荷（原实现用栈顶剩余帧的 mark 会一并丢弃祖先分配）。
    #[test]
    fn truncate_above_restores_shallowest_popped_cursor() {
        let base = region_depth();
        region_frame_enter();
        let outer = Value::from_str_fresh("outer_payload_must_survive_pop_aa!");
        assert!(outer.is_region_payload());
        region_frame_enter();
        let inner1 = Value::from_str_fresh("inner1_payload_popped_bbbbbbbbbb!");
        assert!(inner1.is_region_payload());
        region_frame_enter();
        let inner2 = Value::from_str_fresh("inner2_payload_popped_cccccccccc!");
        assert!(inner2.is_region_payload());
        let d_outer = base + 1;
        region_truncate_to(d_outer);
        assert_eq!(region_depth(), d_outer);
        // 祖先帧载荷仍活：指针落在活帧窗口内且可安全提升。
        let mut promoted = outer;
        assert!(promoted.is_region_payload());
        promoted.promote_if_region();
        assert_eq!(promoted.as_str(), "outer_payload_must_survive_pop_aa!");
        drop(inner1);
        drop(inner2);
        // 收尾：弹出外层真帧并清场 FRAME 记账。
        let _ = settle_ok(Value::empty());
        region_truncate_to(base);
        let _ = promoted;
    }
}
