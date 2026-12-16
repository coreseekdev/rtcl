//! Nanopass IR 层级（设计文档 §7.3）: L1（lane 标注）、L2（分配决策）、
//! L3（结构化 wasm 指令 IR）。L0 = `rtcl_ir::ByteCode`（现有）、L4 = wasm
//! 字节（wasm-encoder 输出）。每层 `Display` 可 golden 测试；`check::`
//! 提供逐层校验器（cpcheck 模式）。

use crate::abi::BinOp;
use rtcl_ir::opcode::OpCode;
use std::fmt;

// ── L1 ─────────────────────────────────────────────────────────────────────

/// 操作数/结果的静态 lane 假设（`annotate_lane` 产出）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    /// 确定是 tagged 立即数（来自 PushInt/PushTrue/PushFalse 等常量）。
    Imm,
    /// 运行时未知（变量读、宿主调用结果、…）。
    Any,
    /// C-float（§5）：确定是 Float rep（PushFloat 直产；算术按类型规
    /// 则传播）。**线性近似**——分支汇合点未做 meet（then 臂 Float、
    /// else 臂 Any 时线性模拟取后至者），plan_guards 侧在引入任何
    /// 「凭 lane 省守卫」的优化前必须先补汇合 meet，否则不可信任。
    Float,
}

/// 一条标注后的 L1 指令。
#[derive(Debug, Clone, PartialEq)]
pub struct L1Op {
    pub op: OpCode,
    /// 两个输入槽的 lane（不足两位时后位填 [`Lane::Any`]）。
    pub in_lanes: [Lane; 2],
    pub out_lane: Lane,
    /// `plan_guards` 是否给该 op 计划了双立即数守卫（false = 全走宿主
    /// 或纯常量，无需守卫）。
    pub guarded: bool,
}

/// L1 = L0 + lane 标注（每 op 操作数假设 + 守卫点位）。
#[derive(Debug, Clone, PartialEq)]
pub struct L1 {
    pub ops: Vec<L1Op>,
}

// strict-lint/体积：Display 仅被 native golden 测试与 JIT_L3 诊断消费
//（wasm 上 env 门恒关）；wasm 目标编译时整体剔除，省 data/format 段。
#[cfg(not(target_family = "wasm"))]
impl fmt::Display for L1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "L1 ({} ops):", self.ops.len())?;
        for (i, a) in self.ops.iter().enumerate() {
            let lane = |l: Lane| match l {
                Lane::Imm => "imm",
                Lane::Any => "any",
                Lane::Float => "f64",
            };
            writeln!(
                f,
                "{:04} {:<28} in=[{},{}] out={} guard={}",
                i,
                a.op,
                lane(a.in_lanes[0]),
                lane(a.in_lanes[1]),
                lane(a.out_lane),
                a.guarded
            )?;
        }
        Ok(())
    }
}

// ── L2 ─────────────────────────────────────────────────────────────────────

/// 一个被引用的变量名常量（`escape` 收集，`alloc_locals` 定槽）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VarSlot {
    /// 常量池索引；宿主侧句柄 = `CONST_BASE + idx`。
    pub const_idx: u32,
    /// 常量池中的名字文本。
    pub name: String,
    /// 变量缓存的内存下标（`abi::cache`）。
    pub cache: u32,
}

/// 回边（target < source 的转移）——fuel/epoch 织入点 + 其 fuel 失败
/// 上下文（alloc_locals 同时为每个回边追加的 FailInfo 的表索引）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backedge {
    pub src: u32,
    pub target: u32,
    pub fail: u32,
}

/// 统一表重映射偏移（bundle 跨成员直连开启时随单元下发）。
///
/// Module/App bundle 把全部成员的常量池 / locals 伪常量段 / 站点表 /
/// foreach info 表合并为单一池（`SessionTemplate` 共享一份），各成员
/// 发射用重映射索引——名字句柄、PushConst 句柄、站点/(info) 下标跨成员
/// 一致后，会话单栈（with_top）解析在被直连进入的成员体内同样正确。
/// `l2.vars.const_idx` **保持池相对**（fast 槽推导 = const_idx − 本单元
/// consts_len），重映射只在发射边界发生（`RemapOff::map_const`）。
#[derive(Debug, Clone, Copy)]
pub struct RemapOff {
    /// 本单元常量数（池相对 ↔ 统一索引的分界）。
    pub consts_len: u32,
    /// 本单元实常量在统一池中的前缀偏移。
    pub consts_pfx: u32,
    /// 本单元 locals 伪常量段在统一 locals 段中的前缀偏移。
    pub locals_pfx: u32,
    /// 统一池实常量总数（统一伪常量段基址）。
    pub total_consts: u32,
    /// 本单元站点在统一站点表中的前缀偏移。
    pub sites_pfx: u32,
    /// 本单元 foreach info 在统一 info 表中的前缀偏移。
    pub infos_pfx: u32,
}

impl RemapOff {
    /// 池相对 const 索引（含 locals 伪常量段）→ 统一池索引。
    #[inline]
    pub fn map_const(&self, idx: u32) -> u32 {
        if idx < self.consts_len {
            self.consts_pfx + idx
        } else {
            self.total_consts + self.locals_pfx + (idx - self.consts_len)
        }
    }

    /// 池相对站点索引 → 统一站点索引。
    #[inline]
    pub fn map_site(&self, site: u32) -> u32 {
        self.sites_pfx + site
    }

    /// 池相对 foreach info 索引 → 统一 info 索引。
    #[inline]
    pub fn map_info(&self, info: u32) -> u32 {
        self.infos_pfx + info
    }
}

/// 失败点归属的 op 类别——case-a 帧构建器需要知道「站点帧已由嵌套
/// eval 追加（Call）还是需要驱动补（EvalExpr）或走 pending 语义
/// （EvalScript/LoadVar）」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailKind {
    /// Call/DynCall：嵌套 eval 已含站点帧，驱动不补。
    Call,
    /// EvalScript：word 语义——站点帧走 pending（最后追加）。
    EvalScript,
    /// EvalExpr：驱动补站点 harness 帧。
    EvalExpr,
    /// 其余（变量/算术/bool/foreach bind/回边 fuel）：case-b 路径。
    Cold,
}

/// 宿主调用失败点的静态上下文（编译期模拟烘焙；运行时 bodies/cur_site
/// 在结构化 ByteCode 上是路径不变的）。
#[derive(Debug, Clone, PartialEq)]
pub struct FailInfo {
    /// 出错 op 的下标（诊断用）。
    pub pc: u32,
    /// 当时 cur_site（BeginCmd 语境）。
    pub site: u32,
    /// 当时开着的 region 栈（内层在末尾）——`unwind_subs` 的驱动侧复刻
    /// 需要它。`(kind, site)` 对。
    pub bodies: Vec<(BodyKind, u32)>,
    /// 词操作（LoadVar）——M1' 中 err_from_subst 恒 false，保留协议位。
    pub word_op: bool,
    /// 失败 op 类别（case-a 帧构建用）。
    pub kind: FailKind,
    /// kind-5 Next 区域 continue 逃逸解析（loop_signal 快照期复刻）：
    /// None = 普通 continue（内跳最近循环 cont）；Some(ESC_UNIT) =
    /// 逃逸到单元边界（wasm return CONTINUE，proc 边界转错）；Some(pc)
    /// = 跳到第一个 body 区祖先循环的 cont。
    pub esc: Option<u32>,
}

/// FailInfo.esc 的单元边界哨兵。
pub const ESC_UNIT: u32 = u32::MAX;

/// 内联 region 种类（vm_exec `Region` 的静态子集）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyKind {
    Body,
    Next,
    Sub,
    Expr,
    /// framed foreach/lmap 体（bool = lmap 标志——帧文本不同）。
    BodyFramed(bool),
}

#[cfg(not(target_family = "wasm"))]
impl fmt::Display for BodyKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            BodyKind::Body => "body",
            BodyKind::Next => "next",
            BodyKind::Sub => "sub",
            BodyKind::Expr => "expr",
            BodyKind::BodyFramed(_) => "bodyframed",
        })
    }
}

/// L2 = L1 + slot→wasm-local/内存分配决策。
#[derive(Debug, Clone, PartialEq)]
pub struct L2 {
    pub ops: Vec<L1Op>,
    /// 每条 op 的输入栈槽（值寄存器下标）与输出槽（若有）。
    pub reads: Vec<Vec<u32>>,
    pub writes: Vec<Option<u32>>,
    /// 值栈最大深度 = i64 寄存器个数。
    pub max_depth: u32,
    /// 每 op 执行后的值栈深度（alloc_locals 的线性模拟产物；lower 的
    /// ForeachEnd dst 定位等消费者用——重放需复刻 ForeachStart 的
    /// ngroups 特判，查表免重复）。
    pub depth_after: Vec<u32>,
    /// 变量缓存槽（按首次引用顺序）。
    pub vars: Vec<VarSlot>,
    /// 宿主失败点表（`rtcl.fail(fail_id)` 的 fail_id 下标）。
    pub fails: Vec<FailInfo>,
    /// 每个「会失败的宿主交互」op 的 fail 表索引（无则 None）——
    /// 与 `ops` 平行。
    pub fail_of: Vec<Option<u32>>,
    /// 常量池中被引用的字符串（句柄 = CONST_BASE + 常量池下标）。
    pub used_consts: Vec<u32>,
    /// 控制流边（结构化用）：`edges[i]` = op i 的后继 pc 集。
    pub edges: Vec<Vec<u32>>,
    /// 回边（target < source 的转移）——fuel/epoch 织入点。
    pub backedges: Vec<Backedge>,
    /// 值池空值/常量基址（见 `abi`）。
    pub const_base: u32,
}

#[cfg(not(target_family = "wasm"))]
impl fmt::Display for L2 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "L2: {} ops, depth {}, {} vars, {} fails, backedges {:?}",
            self.ops.len(),
            self.max_depth,
            self.vars.len(),
            self.fails.len(),
            self.backedges
        )?;
        for (i, a) in self.ops.iter().enumerate() {
            writeln!(
                f,
                "{:04} {:<28} r={:?} w={:?} fail={:?}",
                i, a.op, self.reads[i], self.writes[i], self.fail_of[i]
            )?;
        }
        if !self.vars.is_empty() {
            writeln!(f, "vars:")?;
            for v in &self.vars {
                writeln!(f, "  cache={} {} (const {})", v.cache, v.name, v.const_idx)?;
            }
        }
        for (i, fi) in self.fails.iter().enumerate() {
            let bodies: Vec<String> = fi.bodies.iter().map(|(k, s)| format!("{k}:{s}")).collect();
            writeln!(
                f,
                "fail[{i}] pc={} site={} word={} kind={:?} bodies=[{}]",
                fi.pc,
                fi.site,
                fi.word_op,
                fi.kind,
                bodies.join(" ")
            )?;
        }
        Ok(())
    }
}

// ── L3 ─────────────────────────────────────────────────────────────────────

/// 值寄存器（tagged i64）与布尔寄存器（i32）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reg(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BReg(pub u32);

/// 结构化指令树。`target` = 待解析的目标 pc（lower 构造）；`depth` 由
/// phase B 按标签栈解析后生效；`backedge` 由 lower 依据目标回边判定
/// （`instrument` 只读该标记）。
#[derive(Debug, Clone, PartialEq)]
#[expect(
    clippy::large_enum_variant,
    reason = "AST 树形容器变体（Seq/Loop/If 持 Vec 与分支表）天然大于叶子；Box 化会给每节点热路径加间接与堆分配"
)]
pub enum L3 {
    Seq(Vec<L3>),
    /// `cond != 0` → then，否则 else；`j` = 汇合点 pc（自身的 br 标签）。
    If {
        cond: BReg,
        j: u32,
        then_: Box<L3>,
        else_: Box<L3>,
    },
    /// header = 回边目标 pc（loop 标签），exit = LoopEnter 的 brk（外层
    /// block 标签）。
    Loop {
        header: u32,
        exit: u32,
        body: Box<L3>,
    },
    /// 显式标签块（前向跳过区域的续体标签）。
    Block {
        cont: u32,
        body: Box<L3>,
    },
    Br {
        target: u32,
        depth: u32,
        backedge: bool,
        fail: u32,
    },
    BrIf {
        target: u32,
        depth: u32,
        cond: BReg,
        when_zero: bool,
        backedge: bool,
        fail: u32,
    },
    Instr(Instr),
}

/// 语义模板（lower 产出；assemble 展开为 wasm 指令序列——快车道模板 +
/// 兜底 import 模板，§7.3）。
#[derive(Debug, Clone, PartialEq)]
pub enum Instr {
    /// tagged 常量（立即数或预驻留句柄，bits 直接烘焙）。
    Const {
        dst: Reg,
        bits: i64,
        what: ConstWhat,
    },
    Copy {
        dst: Reg,
        src: Reg,
    },
    /// PushFloat：box_float 宿主装箱（float lane off，C-float 里程碑）。
    BoxFloat {
        dst: Reg,
        v: f64,
    },
    /// `Concat(n)`：n 个输入寄存器字符串拼接（宿主 as_str 路由）。
    Concat {
        dst: Reg,
        srcs: Vec<Reg>,
        fail: u32,
    },
    /// ForeachStart：弹 ngroups 数据值（写暂存区）→ 宿主 strict 解析 +
    /// bind(0)，返回 tagged iters（0 = 空转）或哨兵。
    ForeachStart {
        info: u32,
        ngroups: u16,
        counter: u32,
        srcs: Vec<Reg>,
        fail: u32,
    },
    /// ForeachStep：counter+1 → i；bb = (i < iters)。
    ForeachStep {
        counter: u32,
        b: BReg,
    },
    /// ForeachEntry：bb = (i < iters)（不自增——循环首检查）。
    ForeachEntry {
        counter: u32,
        b: BReg,
    },
    /// ForeachBind：宿主 bind(i)（含 framed 错误装饰复刻）。
    ForeachBind {
        info: u32,
        counter: u32,
        fail: u32,
    },
    /// ForeachCollect（lmap）：弹值入宿主 collected。
    ForeachCollect {
        src: Reg,
    },
    /// ForeachEnd：弹循环态，压 empty/collected。
    ForeachEnd {
        dst: Reg,
    },
    /// EvalScript：弹值 → 宿主 `interp.eval`（词边界，word_op 失败语境）。
    EvalScript {
        dst: Reg,
        src: Reg,
        fail: u32,
    },
    /// EvalExpr：弹值 → 宿主 `interp.eval_expr`。
    EvalExpr {
        dst: Reg,
        src: Reg,
        fail: u32,
    },
    /// `lappend <literal-var> <value>`（name-keyed 宿主全语义）。
    LappendVar {
        dst: Reg,
        src: Reg,
        var: u32,
        fail: u32,
    },
    /// 变量/常量/宿主交互模板（展开含守卫与哨兵检查）。
    LoadVar {
        dst: Reg,
        var: u32,
        fail: u32,
    },
    StoreVar {
        src: Reg,
        var: u32,
        keep: bool,
        fail: u32,
    },
    IncrVar {
        dst: Reg,
        var: u32,
        amount: i64,
        fail: u32,
        site: u32,
    },
    /// §4 快车道二元运算（guard: 双立即数；失败 → binary_op 兜底）。
    Arith {
        kind: BinOp,
        dst: Reg,
        a: Reg,
        b: Reg,
        fail: u32,
    },
    /// §4 比较免 untag：tagged word 上 i64 比较。
    Cmp {
        cc: CmpOp,
        dst: Reg,
        a: Reg,
        b: Reg,
        fail: u32,
    },
    /// 一元（Neg/Not/BitNot）。
    Unary {
        kind: BinOp,
        dst: Reg,
        a: Reg,
        fail: u32,
    },
    /// strict_bool 兜底（JumpTrue/JumpFalse 的 TOS）→ 0/1 布尔寄存器。
    BoolTest {
        dst: BReg,
        v: Reg,
        fail: u32,
    },
    /// 产生者已知是 tagged 0/1（Cmp/Eq/Ne/And/Or/Not/StrEq/StrNe 的
    /// 输出恒为 tag(0)/tag(1)）——纯转换，无宿主路径。
    BoolOfBool {
        dst: BReg,
        v: Reg,
    },
    /// 命令分派（宿主 eval 路由；含缓存 flush 与 break/continue 出口）。
    /// `brk`/`cont` = 出口目标 pc（无循环 = None）；`cont_back` = continue
    /// 目标是回边（需 fuel 计步）；phase B 会把目标 pc 改写为分支深度。
    CallSite {
        dst: Reg,
        cmd_id: u16,
        argc: u32,
        fail: u32,
        /// 站点索引（宿主 eval 路由/错误帧用——静态正确，见 fail 表）。
        site: u32,
        /// 实参寄存器（含命令名——dispatch_values 的 args[0] 语义）；
        /// 直连路由写暂存区用。
        srcs: Vec<Reg>,
        brk: Option<u32>,
        cont: Option<u32>,
        cont_back: bool,
        /// kind-5 逃逸目标（fail 表的 esc 副本；ESC_UNIT = 单元返回）。
        esc: Option<u32>,
        /// phase B 解析后的出口深度（None = 无循环或不可达标签）。
        brk_depth: Option<u32>,
        cont_depth: Option<u32>,
        /// kind-5 的逃逸深度（Some(MAX) 副本时恒 None = 单元返回）。
        esc_depth: Option<u32>,
    },
    /// `rtcl.fail(fail_id)` + 返回 TCL_ERROR。
    Fail {
        fail: u32,
    },
    /// `rtcl.fail(fail_id)`（记录失败点）后按 `code` 返回——单元级
    /// break/continue 出口的帧归属快照（D-11 顶层解码的 cur_site 源）。
    /// 与 `Fail` 的差别：返回码是 BREAK/CONTINUE 而非 ERROR。
    FlowExit {
        code: i32,
        fail: u32,
    },
    SetResult {
        src: Reg,
    },
    ReturnCode {
        code: i32,
    },
    /// Exit op → 宿主终局（driver 复刻 rtcl 文件模式行为）。
    Exit {
        code: i32,
    },
    /// BeginCmd：模块私有 `cur_site` global 更新（宿主 call 路由需要
    /// 当前命令站点文本/行号）。
    SetSite(u32),
    /// `instrument` 织入：fuel 自减 + refuel + 哨兵检查。
    BackedgeFuel {
        fail: u32,
    },
    /// `instrument` 织入：入口快照/回边比对 epoch，不等 → STALE。
    EpochCheck {
        at_entry: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConstWhat {
    Imm,
    Handle,
}

/// 数值比较种类（§4 表）。tagged word 上直接 `i64.lt_s` 等即可。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmpOp {
    Lt,
    Gt,
    Le,
    Ge,
}

#[cfg(not(target_family = "wasm"))]
impl fmt::Display for L3 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt_l3(self, f, 0)
    }
}

fn pad(n: usize) -> String {
    "  ".repeat(n)
}

fn fmt_l3(n: &L3, f: &mut fmt::Formatter<'_>, ind: usize) -> fmt::Result {
    match n {
        L3::Seq(items) => {
            writeln!(f, "{}seq", pad(ind))?;
            for i in items {
                fmt_l3(i, f, ind + 1)?;
            }
            Ok(())
        }
        L3::If {
            cond,
            j,
            then_,
            else_,
        } => {
            writeln!(f, "{}if b{} (j={})", pad(ind), cond.0, j)?;
            fmt_l3(then_, f, ind + 1)?;
            writeln!(f, "{}else", pad(ind))?;
            fmt_l3(else_, f, ind + 1)?;
            writeln!(f, "{}end", pad(ind))
        }
        L3::Loop { header, exit, body } => {
            writeln!(f, "{}loop hdr={} exit={}", pad(ind), header, exit)?;
            fmt_l3(body, f, ind + 1)?;
            writeln!(f, "{}end", pad(ind))
        }
        L3::Block { cont, body } => {
            writeln!(f, "{}block cont={}", pad(ind), cont)?;
            fmt_l3(body, f, ind + 1)?;
            writeln!(f, "{}end", pad(ind))
        }
        L3::Br {
            depth, backedge, ..
        } => {
            writeln!(
                f,
                "{}br {}{}",
                pad(ind),
                depth,
                if *backedge { " (backedge)" } else { "" }
            )
        }
        L3::BrIf {
            depth,
            cond,
            when_zero,
            backedge,
            ..
        } => {
            writeln!(
                f,
                "{}br_if {} b{} when{}{}",
                pad(ind),
                depth,
                cond.0,
                if *when_zero { "=0" } else { "!=0" },
                if *backedge { " (backedge)" } else { "" }
            )
        }
        L3::Instr(i) => writeln!(f, "{}{:?}", pad(ind), i),
    }
}
