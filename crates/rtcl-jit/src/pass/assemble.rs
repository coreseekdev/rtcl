//! `assemble` — L3→L4：wasm-encoder 模块组装（types/imports/globals/
//! memory/code）。每个 L3 模板展开为「快车道 + 守卫 + 宿主兜底」的
//! wasm 指令序列（§4 表的落地）。
//!
//! 寄存器布局（run 的 locals）：
//! `[0 .. max_depth) = 值栈槽(i64)`、`max_depth = 出口/空值槽`、
//! `max_depth+1 = SCRATCH(i64)`、`max_depth+2 = EPOCH_HOME(i64)`、
//! `max_depth+3 .. +bregs = 布尔寄存器(i32)`、最后一枚 = FAIL kind(i32)。

use crate::abi::{self, cache, code, funs, import, ty, BinOp};
use crate::ir::{CmpOp, ConstWhat, Instr, L2, L3};
use crate::pass::EmitConfig;
use rtcl_ir::bytecode::ByteCode;
use wasm_encoder::{
    BlockType, CodeSection, EntityType, ExportKind, ExportSection, Function, FunctionSection,
    GlobalSection, GlobalType, ImportSection, Instruction, MemArg, MemorySection, MemoryType,
    Module, RefType, TableType, TypeSection, ValType,
};

const I64: ValType = ValType::I64;
const I32: ValType = ValType::I32;

struct Env<'a> {
    l2: &'a L2,
    /// foreach 计数器（i/iters 对）的 local 基址。
    foreach_base: u32,
    scratch: u32,
    epoch_home: u32,
    bool_base: u32,
    kind: u32,
    /// C-float（§5）：f64 双暂存 local（操作数缓存），float lane on 时
    /// 算术/比较的守卫-内联路径用。恒为该函数 local 末组。
    float_lane: bool,
    fa: u32,
    fb: u32,
    /// M2 slot 单态缓存（classic tier）：per-var 的 wasm local 组——
    /// `ic_base+var` = 缓存的 tagged 值（i64），`iv_base+var` = 有效位
    /// （i32，1=有效）。有效不变式：ivalid=1 ⇒ caching==1 且缓存值 ==
    /// interp 变量值。维护：fill 仅在 caching==1 语境；caching=1→0 的
    /// 全部转移点（binary_op/call/call_argv/foreach×2/eval×2/lappend
    /// 宿主 import）之后整表失效；StoreVar/IncrVar 写同步刷新。
    ic_base: u32,
    iv_base: u32,
    /// fast-tier（proc_main 发射中）：Some(ctx) 时——LoadVar(参数)→
    /// local.get；SetResult 免宿主直记寄存器；fail/出口返回
    /// (i64 哨兵, i32 rc) 多值；cur_site global 下标由 `site_g` 决定。
    fast: Option<FastCtx>,
    /// 模块内 `cur_site` global 下标（classic 模块=3，含 fast 导入模块=7）。
    site_g: u32,
    /// 共享线性内存偏移基址（独立模块=0；Wasm-in-Wasm 共享宿主线性内存时
    /// 指向宿主静态 JIT 缓冲区，零指令代价经 MemArg.offset 偏置）。
    mem_base: u32,
    /// 统一表重映射偏移（bundle 跨成员直连开启时 Some——名字句柄、
    /// PushConst 句柄、站点/info 下标在发射点重映射到统一池）。
    remap: Option<crate::ir::RemapOff>,
    /// handler-table 模式（C1）：宿主交互 call_indirect rtcl.funs
    /// 直调 guest 导出（零 JS 跳）；false = import 面。
    handler_table: bool,
    /// C2d 尾位置站点集（见 FastCtx 同名字段）。
    tail_sites: &'a rustc_hash::FxHashSet<(u32, u32)>,
}

struct FastCtx {
    /// var（l2.vars 下标）→ slot（per-depth 参数区偏移 = slot*8）；
    /// 两段布局：[0,nparams) 参数段（wrapper 预填非 0），[nparams,)
    /// 局部段（wrapper 清零 = 未写）。
    param_slot: rustc_hash::FxHashMap<u32, u32>,
    nparams: u32,
    /// 槽数（= nvars，≤ MAX_SLOTS_PER_PROC——末槽保留给脏位掩码）。
    nslots: u32,
    /// slot → name handle（lazy-flush 逆查；param_slot 的反转）。
    slot_names: Vec<i32>,
    /// foreach info → [(fast_slot, name_h)]（循环变量定向 resync 表；
    /// 无 fast 槽的循环变量不在表内——其读取走宿主路由）。
    foreach_var_handles: rustc_hash::FxHashMap<u32, Vec<(u32, i32)>>,
    /// var_idx → 名字句柄（调用后槽重同步）。
    var_names: Vec<i32>,
    /// resync 临时 i64 local 下标（fast_impl 的 i64 组末尾追加位）。
    tmp64: u32,
    /// 槽切片基址缓存 i32 local（fast_impl 入口算一次）。
    slot_base: u32,
    /// 体含 StoreVar/IncrVar（槽写）才需要 lazy-flush 机器——纯读
    /// 形状（fib）掩码恒 0，wrapper 清零/出口 flush/CallSite flush
    /// 全免（每调用 ~12 指令协议开销）。
    has_slot_writes: bool,
    /// Cmp-BoolOfBool 融合表（Cmp dst reg -> 目标 BReg）：Cmp 结果仅被
    /// 紧随 BoolOfBool 消费（全单元 use-count==1）时，fast 臂 i32 比较
    /// 结果直写 b 寄存器、BoolOfBool 空转（循环条件省 ~7 指令/迭代）。
    fused_cmp: rustc_hash::FxHashMap<u32, u32>,
    /// 体含 CallSite 才需要调用后 resync（纯算术叶子无人可写本帧
    /// 槽——fib 内层叶路径免 per-var 宿主读，性能关键）。
    resync_on: bool,
    /// SetResult 记录的结果寄存器（ReturnCode 出口读取）。
    res_reg: std::cell::Cell<Option<u32>>,
    /// 编译期 tier1 epoch（CallSite 槽缓存失效基准）。
    epoch: u64,
    /// 直连站点表（自递归 + 跨成员，bundle 布局期判定）：site → 目标
    /// wrapper 直呼参数。取代旧 self_call 集合——跨成员直连要求统一
    /// 常量池（RemapOff）后名字柄/站点跨成员一致，会话单栈解析即正确。
    direct: rustc_hash::FxHashMap<u32, DirectEdge>,
    /// 本单元的 entry id（C2d 跨成员尾调的自/跨判别键）。
    self_entry_id: i32,
}

/// 一条直连边（CallSite → 目标成员 wrapper）的发射参数。
#[derive(Debug, Clone, Copy)]
pub(crate) struct DirectEdge {
    /// 目标 proc_main wrapper 的函数段下标（自边 = 本单元 wrap，跨边 =
    /// 被调成员 wrap）。
    pub wrap_idx: u32,
    /// 目标成员 entry_id（C2a 帧协议 FRAME_ENTER 的 ctx 解析键）。
    pub entry_id: i32,
    /// 静态 argc 期望值（目标 nparams + 1）——不符则不走直连
    /// （wrong#args 语义交宿主分派给规范错误）。
    pub argc: u32,
}

/// 直连深度闸（CallSite 直连臂 + exec 钩子镜像降档共用）：超过后不再
/// 嵌套 wasm 帧——调用方回落宿主分派、钩子把更深层路由 interp。
pub(crate) const DIRECT_DEPTH_LIMIT: i32 = 150;

/// bundle 布局期下发给 [`emit_unit_bodies`] 的直连边集合。
#[derive(Debug, Clone, Default)]
pub(crate) struct DirectSpec {
    /// 自递归边：site → slot 参数实值（统一表 = 词柄+基址；遗留 =
    /// 成员 id。wrapper 下标 = fast_impl_idx+1，argc = 本单元
    /// nparams+1，发射期补全）。
    pub self_sites: rustc_hash::FxHashMap<u32, i32>,
    /// 自边的 entry_id（C2a 帧协议 ctx 解析键；单单元 = 0）。
    pub self_entry_id: i32,
    /// 跨成员边：site → 完整直连参数。
    pub cross: rustc_hash::FxHashMap<u32, DirectEdge>,
}

impl<'a> Env<'a> {
    fn b(&self, b: u32) -> u32 {
        self.bool_base + b
    }
    /// 池相对 const 索引 → 统一池索引（无统一表时恒等）。
    fn map_const(&self, idx: u32) -> u32 {
        match &self.remap {
            Some(o) => o.map_const(idx),
            None => idx,
        }
    }
    fn site_id(&self, site: u32) -> u32 {
        match &self.remap {
            Some(o) => o.map_site(site),
            None => site,
        }
    }
    fn info_id(&self, info: u32) -> u32 {
        match &self.remap {
            Some(o) => o.map_info(info),
            None => info,
        }
    }
    fn name_handle(&self, var: u32) -> i32 {
        crate::abi::const_handle(self.map_const(self.l2.vars[var as usize].const_idx)) as i32
    }
    /// 宿主交互调用（纯导入）：handler-table 模式 = funs 表 call_indirect
    /// 直调 guest 导出（零 JS 跳）；否则既有 import。`ty_idx` 必须与该
    /// handler 的 ABI 签名一致（`crate::abi::ty`）。
    fn call(&self, f: &mut Function, imp: u32, ty_idx: u32, funs_slot: u32) {
        self.call_import(f, imp, ty_idx, funs_slot, false);
    }
    /// impure 宿主交互（原 JS impure 包装器名单：call/foreach_start/
    /// foreach_bind/eval_script/eval_expr/lappend_var/call_argv/
    /// resolve_proc）——table 模式下进入前置 caching=0。
    fn call_impure(&self, f: &mut Function, imp: u32, ty_idx: u32, funs_slot: u32) {
        self.call_import(f, imp, ty_idx, funs_slot, true);
    }
    /// 双模式发射公共体。
    fn call_import(&self, f: &mut Function, imp: u32, ty_idx: u32, funs_slot: u32, impure: bool) {
        if self.handler_table {
            if impure {
                // 原 JS impure 包装器职责搬进 wasm：宿主交互前
                // caching=0（命令可写任意帧变量/触发 trace——M2 缓存
                // 失效门，与发射端 icache 位清除互补）。
                f.instruction(&Instruction::I32Const(0));
                f.instruction(&Instruction::GlobalSet(2));
            }
            f.instruction(&Instruction::I32Const(funs_slot as i32));
            f.instruction(&Instruction::CallIndirect {
                type_index: ty_idx,
                table_index: 0,
            });
        } else {
            f.instruction(&Instruction::Call(imp));
        }
    }
}

macro_rules! tpl {
    ($f:expr, $e:expr, $name:expr $(, $arg:expr)* $(,)?) => {
        emit_tpl($f, Some($e), $name, &[$($arg as i64),*])
    };
}

macro_rules! tpl0 {
    ($f:expr, $name:expr $(, $arg:expr)* $(,)?) => {
        emit_tpl($f, None, $name, &[$($arg as i64),*])
    };
}

/// 深度镜像写回：mem[mem_base + FAST_DEPTH_MIRROR] = global[5]。
fn emit_depth_mirror(f: &mut Function, cfg: &EmitConfig) {
    tpl0!(
        f,
        "depth_mirror",
        (cfg.mem_base + cache::FAST_DEPTH_MIRROR) as i64
    );
}

/// 恢复深度/cur_proc 后返回 (哨兵, rc)。
fn emit_wrapper_abort_addr(f: &mut Function, mirror_addr: u32, rc: i32) {
    f.instruction(&Instruction::GlobalGet(5));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::GlobalSet(5));
    tpl0!(f, "depth_mirror", mirror_addr as i64);
    tpl0!(f, "wrapper_abort_tail", rc as i64);
}

/// 恢复 cur_proc（local 3 保存值）并返回 (哨兵, rc)。
fn emit_wrapper_abort(f: &mut Function, cfg: &EmitConfig, rc: i32) {
    emit_wrapper_abort_addr(f, cfg.mem_base + cache::FAST_DEPTH_MIRROR, rc);
}

/// param_base = mem_base + PARAMS + fast_depth * PARAM_STRIDE。
fn emit_param_base(f: &mut Function, e: &Env, dst: u32) {
    tpl!(f, e, "param_base", dst);
}

const EMIT_TEMPLATES: &str = include_str!("../../data/emit_templates.txt");

fn template_map() -> &'static std::collections::HashMap<&'static str, String> {
    static MAP: std::sync::OnceLock<std::collections::HashMap<&'static str, String>> =
        std::sync::OnceLock::new();
    MAP.get_or_init(|| {
        let mut map = std::collections::HashMap::new();
        let mut name = "";
        let mut body = String::new();
        for line in EMIT_TEMPLATES.lines() {
            let line = line.trim();
            if line.starts_with('#') {
                continue;
            }
            if let Some(n) = line
                .strip_prefix('[')
                .and_then(|l| l.split_once(']').map(|(n, _)| n))
            {
                if !name.is_empty() {
                    map.insert(name, std::mem::take(&mut body));
                }
                name = n;
            } else if !name.is_empty() {
                body.push_str(line);
                body.push('\n');
            }
        }
        if !name.is_empty() {
            map.insert(name, body);
        }
        map
    })
}

fn tpl_num(it: &mut std::str::SplitWhitespace<'_>, args: &[i64], e: Option<&Env<'_>>) -> i64 {
    let tok = it.next().expect("missing template operand");
    let mut s = tok.as_bytes();
    let v = tpl_shift(&mut s, args, e);
    assert!(s.is_empty(), "bad template expr {tok}");
    v
}

fn tpl_take(s: &mut &[u8], c: u8) -> bool {
    if s.first() == Some(&c) {
        *s = &s[1..];
        true
    } else {
        false
    }
}

fn tpl_uint(s: &mut &[u8]) -> u64 {
    let st = *s;
    let mut n = 0usize;
    while n < st.len() && st[n].is_ascii_digit() {
        n += 1;
    }
    assert!(n > 0, "bad template number");
    let v = std::str::from_utf8(&st[..n]).unwrap().parse().unwrap();
    *s = &st[n..];
    v
}

fn tpl_shift(s: &mut &[u8], args: &[i64], e: Option<&Env<'_>>) -> i64 {
    let mut v = tpl_add(s, args, e);
    while s.starts_with(b"<<") {
        *s = &s[2..];
        v = v.wrapping_shl(tpl_add(s, args, e) as u32);
    }
    v
}

fn tpl_add(s: &mut &[u8], args: &[i64], e: Option<&Env<'_>>) -> i64 {
    let mut v = tpl_mul(s, args, e);
    loop {
        if tpl_take(s, b'+') {
            v = v.wrapping_add(tpl_mul(s, args, e));
        } else if tpl_take(s, b'-') {
            v = v.wrapping_sub(tpl_mul(s, args, e));
        } else {
            return v;
        }
    }
}

fn tpl_mul(s: &mut &[u8], args: &[i64], e: Option<&Env<'_>>) -> i64 {
    let mut v = tpl_atom(s, args, e);
    while tpl_take(s, b'*') {
        v = v.wrapping_mul(tpl_atom(s, args, e));
    }
    v
}

fn tpl_atom(s: &mut &[u8], args: &[i64], e: Option<&Env<'_>>) -> i64 {
    if tpl_take(s, b'-') {
        return tpl_atom(s, args, e).wrapping_neg();
    }
    if tpl_take(s, b'(') {
        let v = tpl_shift(s, args, e);
        assert!(tpl_take(s, b')'), "unclosed template expr");
        return v;
    }
    if tpl_take(s, b'%') {
        return args[tpl_uint(s) as usize];
    }
    if tpl_take(s, b'@') {
        return tpl_env_atom(s, args, e);
    }
    tpl_uint(s) as i64
}

fn tpl_env_atom(s: &mut &[u8], args: &[i64], e: Option<&Env<'_>>) -> i64 {
    let st = *s;
    let mut n = 0usize;
    while n < st.len() && (st[n].is_ascii_alphanumeric() || st[n] == b'_') {
        n += 1;
    }
    let name = std::str::from_utf8(&st[..n]).unwrap();
    *s = &st[n..];
    let e = e.expect("@ template expression outside Env");
    let arg = if tpl_take(s, b'%') {
        args[tpl_uint(s) as usize]
    } else {
        0
    };
    match name {
        "mem" => e.mem_base as i64,
        "vals" => (e.mem_base + cache::VALUES) as i64,
        "state" => (e.mem_base + cache::STATE) as i64,
        "scratch" => (e.mem_base + cache::SCRATCH) as i64,
        "wordmirror" => (e.mem_base + cache::WORD_MIRROR) as i64,
        "icbase" => e.ic_base as i64,
        "ivbase" => e.iv_base as i64,
        "kind" => e.kind as i64,
        "fa" => e.fa as i64,
        "fb" => e.fb as i64,
        "scratch_local" => e.scratch as i64,
        "epoch_home" => e.epoch_home as i64,
        "nh" => e.name_handle(arg as u32) as i64,
        "b" => e.b(arg as u32) as i64,
        "site" => e.site_id(arg as u32) as i64,
        "info" => e.info_id(arg as u32) as i64,
        "tag" => abi::tag_imm(arg),
        "slotbase" => e.fast.as_ref().expect("fast env atom").slot_base as i64,
        "tmp64" => e.fast.as_ref().expect("fast env atom").tmp64 as i64,
        "fepoch" => e.fast.as_ref().expect("fast env atom").epoch as i64,
        "foreach" => e.foreach_base as i64,
        "site_g" => e.site_g as i64,
        "mirror" => (e.mem_base + cache::FAST_DEPTH_MIRROR) as i64,
        "direct" => (e.mem_base + crate::abi::cache::DIRECT_FLAG) as i64,
        "params" => (e.mem_base + cache::PARAMS) as i64,
        "stride" => cache::PARAM_STRIDE as i64,
        other => panic!("unknown template env atom @{other}"),
    }
}

fn tpl_memarg(it: &mut std::str::SplitWhitespace<'_>, args: &[i64], e: Option<&Env<'_>>) -> MemArg {
    MemArg {
        offset: tpl_num(it, args, e) as u64,
        align: tpl_num(it, args, e) as u32,
        memory_index: 0,
    }
}

const SIMPLE_OPS: &str = include_str!("../../data/wasm_simple_ops.txt");

fn simple_op_bytes(verb: &str) -> Option<&'static [u8]> {
    static MAP: std::sync::OnceLock<std::collections::HashMap<&'static str, Vec<u8>>> =
        std::sync::OnceLock::new();
    MAP.get_or_init(|| {
        SIMPLE_OPS
            .lines()
            .filter_map(|l| {
                let mut it = l.split_whitespace();
                let name = it.next()?;
                if name.starts_with('#') {
                    return None;
                }
                let bytes = it.map(|h| u8::from_str_radix(h, 16).unwrap()).collect();
                Some((name, bytes))
            })
            .collect()
    })
    .get(verb)
    .map(Vec::as_slice)
}

#[allow(unsafe_code)]
pub(crate) fn binop_of(op: u32) -> BinOp {
    assert!(op <= 23, "bad binop code");
    unsafe { std::mem::transmute::<u32, BinOp>(op) }
}

fn emit_ins(f: &mut Function, ins: Instruction) {
    f.instruction(&ins);
}

/// 解释 `data/emit_templates.txt` 中的线性 wasm 指令模板，保证发射字节
/// 与逐指令 Rust 写法完全一致；控制流分支仍由 Rust 决定。
fn emit_tpl(f: &mut Function, e: Option<&Env>, name: &str, args: &[i64]) {
    use Instruction as I;
    let body = template_map()
        .get(name)
        .unwrap_or_else(|| panic!("missing emit template {name}"));
    for line in body.lines() {
        let mut it = line.split_whitespace();
        let Some(verb) = it.next() else { continue };
        if let Some(bytes) = simple_op_bytes(verb) {
            f.raw(bytes.iter().copied());
            continue;
        }
        match verb {
            "local.get" => emit_ins(f, I::LocalGet(tpl_num(&mut it, args, e) as u32)),
            "local.set" => emit_ins(f, I::LocalSet(tpl_num(&mut it, args, e) as u32)),
            "local.tee" => emit_ins(f, I::LocalTee(tpl_num(&mut it, args, e) as u32)),
            "global.get" => emit_ins(f, I::GlobalGet(tpl_num(&mut it, args, e) as u32)),
            "global.set" => emit_ins(f, I::GlobalSet(tpl_num(&mut it, args, e) as u32)),
            "i32.const" => emit_ins(f, I::I32Const(tpl_num(&mut it, args, e) as i32)),
            "i64.const" => emit_ins(f, I::I64Const(tpl_num(&mut it, args, e))),
            "br" => emit_ins(f, I::Br(tpl_num(&mut it, args, e) as u32)),
            "br_if" => emit_ins(f, I::BrIf(tpl_num(&mut it, args, e) as u32)),
            "return_call" => emit_ins(f, I::ReturnCall(tpl_num(&mut it, args, e) as u32)),
            "call" => emit_ins(f, I::Call(tpl_num(&mut it, args, e) as u32)),
            "call_indirect" => emit_ins(
                f,
                I::CallIndirect {
                    type_index: tpl_num(&mut it, args, e) as u32,
                    table_index: 0,
                },
            ),
            "f64.const_bits" => {
                let bits = tpl_num(&mut it, args, e) as u64;
                emit_ins(f, I::F64Const(f64::from_bits(bits).into()));
            }
            "i32.load" => emit_ins(f, I::I32Load(tpl_memarg(&mut it, args, e))),
            "i32.load8_u" => emit_ins(f, I::I32Load8U(tpl_memarg(&mut it, args, e))),
            "i64.load" => emit_ins(f, I::I64Load(tpl_memarg(&mut it, args, e))),
            "i32.store" => emit_ins(f, I::I32Store(tpl_memarg(&mut it, args, e))),
            "i32.store8" => emit_ins(f, I::I32Store8(tpl_memarg(&mut it, args, e))),
            "i64.store" => emit_ins(f, I::I64Store(tpl_memarg(&mut it, args, e))),
            "flush" => emit_flush(e.unwrap(), f, tpl_num(&mut it, args, e) as u32),
            "invalidate" => invalidate_int_caches(e.unwrap(), f),
            "slot_flush" => emit_slot_flush(e.unwrap(), f, tpl_num(&mut it, args, e) as u32),
            "resync_slots" => emit_resync_slots(e.unwrap(), f),
            "tag_bool_set" => {
                let dst = tpl_num(&mut it, args, e) as u32;
                let br = tpl_num(&mut it, args, e);
                if br < 0 {
                    tag_bool(f, dst);
                } else {
                    emit_ins(f, I::LocalSet(br as u32));
                }
            }
            "host" => {
                let imp = tpl_num(&mut it, args, e) as u32;
                let ty_idx = tpl_num(&mut it, args, e) as u32;
                let funs_slot = tpl_num(&mut it, args, e) as u32;
                let impure = tpl_num(&mut it, args, e) != 0;
                let e = e.expect("host call template outside Env");
                if impure {
                    e.call_impure(f, imp, ty_idx, funs_slot);
                } else {
                    e.call(f, imp, ty_idx, funs_slot);
                }
            }
            "fail_path" => {
                let fail = tpl_num(&mut it, args, e) as u32;
                fail_path(e.expect("fail_path template outside Env"), f, fail);
            }
            "float_operand" => {
                let r = tpl_num(&mut it, args, e) as u32;
                let dst_f = tpl_num(&mut it, args, e) as u32;
                let exact = tpl_num(&mut it, args, e) != 0;
                emit_float_operand(f, r, dst_f, exact);
            }
            "fast_return" => {
                let code = tpl_num(&mut it, args, e) as i32;
                let fc = e.unwrap().fast.as_ref().expect("fast_return outside fast");
                match code {
                    code::OK | code::RETURN => match fc.res_reg.get() {
                        Some(r) => emit_ins(f, I::LocalGet(r)),
                        None => emit_ins(f, I::I64Const(abi::tag_imm(0))),
                    },
                    _ => emit_ins(f, I::I64Const(abi::ERR_SENTINEL)),
                }
                emit_ins(f, I::I32Const(code));
                emit_ins(f, I::Return);
            }
            "fuel" => {
                let fail = tpl_num(&mut it, args, e) as u32;
                emit_fuel(e.expect("fuel template outside Env"), f, fail);
            }
            "fused_convert" => {
                let dst = tpl_num(&mut it, args, e) as u32;
                let br = tpl_num(&mut it, args, e);
                if br >= 0 {
                    emit_ins(f, I::LocalGet(dst));
                    emit_ins(f, I::I64Const(1));
                    emit_ins(f, I::I64Ne);
                    emit_ins(f, I::LocalSet(br as u32));
                }
            }
            "call_binop" => {
                let op = tpl_num(&mut it, args, e) as u32;
                let a = tpl_num(&mut it, args, e) as u32;
                let b = tpl_num(&mut it, args, e) as u32;
                let dst = tpl_num(&mut it, args, e) as u32;
                let fail = tpl_num(&mut it, args, e) as u32;
                call_binary_op(binop_of(op), a, b, dst, fail, e.unwrap(), f);
            }
            other => panic!("unknown emit template verb {other}"),
        }
    }
}

/// Emitted function bodies for one compilation unit (shared by single-unit
/// `assemble::run` and multi-unit `bundle` for `Module` / `App`).
pub(crate) struct EmittedUnit {
    pub run_body: Function,
    pub fast: Option<(Function, Function, crate::emit::FastMeta)>,
}

const ABI_TYPES: &str = include_str!("../../data/abi_types.txt");
const ABI_IMPORTS: &str = include_str!("../../data/abi_imports.txt");

fn parse_val_type(tok: &str) -> ValType {
    match tok {
        "i32" => I32,
        "i64" => I64,
        "f64" => ValType::F64,
        _ => panic!("abi table: bad valtype {tok}"),
    }
}

/// Build the shared ABI v2 Wasm `TypeSection` (indices match `crate::abi::ty`).
pub(crate) fn build_types() -> TypeSection {
    let mut types = TypeSection::new();
    for line in ABI_TYPES.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (params, results) = line.split_once("->").expect("abi type row");
        let params: Vec<ValType> = params.split_whitespace().map(parse_val_type).collect();
        let results: Vec<ValType> = results.split_whitespace().map(parse_val_type).collect();
        types.ty().function(params, results);
    }
    types
}

fn emit_import_rows(
    imports: &mut ImportSection,
    section: &str,
    mut_g: &impl Fn(ValType) -> GlobalType,
) {
    let mut active = false;
    for line in ABI_IMPORTS.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            active = name == section;
            continue;
        }
        if !active {
            continue;
        }
        let mut it = line.split_whitespace();
        match it.next().expect("abi import row") {
            "global" => {
                imports.import(
                    "rtcl",
                    it.next().expect("global name"),
                    EntityType::Global(mut_g(parse_val_type(it.next().expect("global ty")))),
                );
            }
            "func" => {
                let name = it.next().expect("func name");
                let ti: u32 = it.next().expect("func ty").parse().expect("func ty num");
                imports.import("rtcl", name, EntityType::Function(ti));
            }
            "memory" => {
                imports.import(
                    "rtcl",
                    "memory",
                    EntityType::Memory(MemoryType {
                        minimum: 1,
                        maximum: None,
                        memory64: false,
                        shared: false,
                        page_size_log2: None,
                    }),
                );
            }
            "table" => {
                imports.import(
                    "rtcl",
                    "funs",
                    EntityType::Table(TableType {
                        element_type: RefType::FUNCREF,
                        minimum: 256,
                        maximum: None,
                        shared: false,
                        table64: false,
                    }),
                );
            }
            other => panic!("abi import row kind {other}"),
        }
    }
}

/// Build the shared ABI v2 `ImportSection` from the declarative ABI table.
pub(crate) fn build_imports(
    with_fast: bool,
    import_memory: bool,
    handler_table: bool,
) -> ImportSection {
    let mut imports = ImportSection::new();
    let mut_g = |t: ValType| GlobalType {
        val_type: t,
        mutable: true,
        shared: false,
    };
    emit_import_rows(&mut imports, "base", &mut_g);
    if handler_table && !with_fast {
        emit_import_rows(&mut imports, "handler_table", &mut_g);
    }
    if with_fast {
        emit_import_rows(&mut imports, "fast", &mut_g);
    } else if import_memory {
        emit_import_rows(&mut imports, "memory", &mut_g);
    }
    imports
}

/// Check whether a lowered unit passes `fast_gate`.
pub(crate) fn is_fast_eligible(l2: &L2, l3: &L3, code: &ByteCode) -> bool {
    fast_gate_inner(l2, l3, code).is_some()
}

/// C2d 尾位置扫描：线性化 L3，CallSite 后跨结构收尾直达
/// SetResult(dst) → ReturnCode(OK/RETURN)。
fn scan_tail_sites(l3: &L3) -> rustc_hash::FxHashSet<(u32, u32)> {
    enum Item<'x> {
        Op(&'x L3),
        End,
    }
    fn collect<'x>(n: &'x L3, out: &mut Vec<Item<'x>>) {
        match n {
            L3::Seq(items) => items.iter().for_each(|i| collect(i, out)),
            L3::If { then_, else_, .. } => {
                collect(then_, out);
                collect(else_, out);
                out.push(Item::End);
            }
            L3::Loop { body, .. } | L3::Block { body, .. } => {
                collect(body, out);
                out.push(Item::End);
            }
            other => out.push(Item::Op(other)),
        }
    }
    let mut lin = Vec::new();
    collect(l3, &mut lin);
    let mut out = rustc_hash::FxHashSet::default();
    for i in 0..lin.len() {
        let Item::Op(L3::Instr(Instr::CallSite { dst, site, .. })) = &lin[i] else {
            continue;
        };
        let mut j = i + 1;
        while matches!(lin.get(j), Some(Item::End)) {
            j += 1;
        }
        let is_res = matches!(
            lin.get(j),
            Some(Item::Op(L3::Instr(Instr::SetResult { src }))) if src.0 == dst.0
        );
        let is_ret = matches!(
            lin.get(j + 1),
            Some(Item::Op(L3::Instr(Instr::ReturnCode { code }))) if matches!(*code, code::OK | code::RETURN)
        );
        if is_res && is_ret {
            out.insert((*site, dst.0));
        }
    }
    out
}

/// Emit `run` + optional `(fast_impl, proc_main)` function bodies for one unit
/// with parameterized `fast_impl_idx` and `cur_site_global`.
pub(crate) fn emit_unit_bodies(
    l3: &L3,
    l2: &L2,
    code: &ByteCode,
    cfg: &EmitConfig,
    fast_impl_idx: u32,
    cur_site_global: u32,
    direct: &DirectSpec,
    remap: Option<crate::ir::RemapOff>,
) -> EmittedUnit {
    let nv = l2.max_depth + 1;
    #[cfg(not(target_family = "wasm"))]
    if crate::env_enabled("JIT_L3") {
        crate::diag_line(&format!("=== L3 (sites={}) ===\n{}", code.sites.len(), l3));
    }
    let bregs = count_bregs(l3);
    let nf = count_foreach(l3);
    let foreach_base = nv + 3;
    if crate::env_enabled("JIT_FT") {
        crate::diag_line(&format!("[gate] {:?}", fast_gate_inner(l2, l3, code)));
    }
    let nparams = fast_gate_inner(l2, l3, code);
    let nvars = l2.vars.len() as u32;
    // C2d：尾位置扫描（RTCL_JIT_TAIL=1 且 fast 发射）——CallSite 后
    // 跨块边界直抵 SetResult{src=dst} → ReturnCode(OK/RETURN)：块间仅
    // 允许结构收尾（If/Loop/Block 的 End）。隐式尾返回码 = OK(0)，
    // `return` = RETURN(2)——两者都算尾位置。
    let tail_sites = if crate::tail_enabled() {
        scan_tail_sites(l3)
    } else {
        Default::default()
    };
    let env = Env {
        l2,
        foreach_base,
        scratch: nv + 1,
        epoch_home: nv + 2,
        bool_base: foreach_base + 2 * nf + nvars,
        kind: foreach_base + 2 * nf + nvars + bregs,
        ic_base: nv + 3 + 2 * nf,
        iv_base: nv + 3 + 2 * nf + nvars + bregs + 1,
        float_lane: cfg.float_lane,
        fa: nv + 3 + 2 * nf + nvars + bregs + 1 + nvars,
        fb: nv + 3 + 2 * nf + nvars + bregs + 1 + nvars + 1,
        fast: None,
        site_g: cur_site_global,
        mem_base: cfg.mem_base,
        remap,
        handler_table: cfg.handler_table,
        tail_sites: &tail_sites,
    };

    let mut body = Function::new(vec![
        (nv + 3 + 2 * nf + nvars, I64), // 值栈 + 出口 + SCRATCH + EPOCH + foreach 对 + icache
        (bregs + 1 + nvars, I32),       // 布尔寄存器 + kind + ivalid
        (2, ValType::F64),              // C-float 暂存（fa/fb）
    ]);

    // ── 序言：cache 区清零 + caching=1（池重置的 wasm 侧承担）──────
    // 池命中的宿主重置此前每调用写 512+vars 字节 + 1 次 global.set
    //（~120ns）；搬进序言后每 var 2 条 store（~2ns）+ 1 条 global.set，
    // 且宿主 pool_reset 瘦身为纯 reset_for_reuse。语义：清零发生在
    // 任何 LoadVar 之前——cache 契约「caching=1 ⇒ VALUES 槽新鲜」在
    // 运行起点成立；运行中的 impure 路由仍以 caching=0 失效整窗。
    // 变量数 = l2.vars.len()（名字键变量表）——nv 是值栈寄存器数，
    // 两者无关；少清会让池复用读到陈旧缓存（namespace-old-7.10 实证）。
    // （nvars 已在 env 构造前计算。）
    // 地址风格 = 全文件约定：I32Const(0) + MemArg.offset（有效地址 =
    // addr + offset；双写会让清零落到 2×off——namespace-old-7.10 实证）。
    for var in 0..nvars {
        tpl!(&mut body, &env, "prologue_zero_var", var);
    }
    body.instruction(&Instruction::I32Const(1));
    body.instruction(&Instruction::GlobalSet(2)); // caching = 1

    emit_node(l3, &env, &mut body);
    body.instruction(&Instruction::End); // 函数终结（wasm-encoder 不自动补）

    // ── fast-tier：fast_impl + proc_main 薄 wrapper ──────────────────
    // 三函数结构：proc_main(3 个 i32 参数) 占 local 0-2 会推移值栈寄存器
    // 布局（kind/scratch/epoch 全错位）——所以 fast 体放**无参**的
    // fast_impl（局部布局与 run 完全一致，零移位）；proc_main 只做
    // cur_proc 保存/设置、fast_depth++、参数区拷贝（per-depth 切片，
    // 递归互不覆盖）、fuel、尾调 fast_impl、出栈恢复。
    let mut fast_meta = None;
    let mut fast_impl: Option<Function> = None;
    let mut fast_wrap: Option<Function> = None;
    if let Some(np) = nparams {
        // 参数 var 映射：l2.vars 中 const_idx ∈ [const_base, const_base+np)
        let mut param_slot = rustc_hash::FxHashMap::default();
        let consts_len2 = code.constants().len() as u32;
        let mut nvars2 = 0usize;
        for (vi, v) in l2.vars.iter().enumerate() {
            if let Some(slot) = v.const_idx.checked_sub(consts_len2) {
                nvars2 = nvars2.max(slot as usize + 1);
                param_slot.insert(vi as u32, slot);
            }
        }
        let nvars = nvars2;
        // M2 缓存组（fast 侧预留；classic 同字段）：icache 追加在 i64
        // 组末（TMP64 之后）——i32 侧全部绝对基址随之平移（同 run 的
        // 撞位教训）。
        let fb_ic = l2.vars.len() as u32;
        // fast_impl 的 i64 组比 run 多一枚 TMP64（resync 临时，落位
        // nv+3+2nf）——fast 语境的全部寄存器基址随之 +1（WAT 反汇编
        // 实证：Env 沿用 run 基址时首个 i32 寄存器与 TMP64 撞位，
        // i64/i32 型错配 = 模块校验失败）。
        let fast_foreach_base = nv + 5 + 2 * nf + fb_ic;
        // 槽切片基址缓存 i32 local（入口算一次 = PARAMS + depth*STRIDE，
        // fast_impl 内恒定）：所有槽寻址 5 指令 → 1 local.get（fl 循环
        // 8 个寻址点/迭代，~35 指令/迭代）。
        let slot_base_local = nv + 4 + 2 * nf + fb_ic;
        let vnh = {
            let mut v = vec![0i32; l2.vars.len()];
            for (vi, vv) in l2.vars.iter().enumerate() {
                v[vi] = crate::abi::const_handle(env.map_const(vv.const_idx)) as i32;
            }
            v
        };
        let slot_names = {
            let mut sn = vec![0i32; nvars];
            for (vi, slot) in &param_slot {
                sn[*slot as usize] = vnh[*vi as usize];
            }
            sn
        };
        // 字节码 locals 槽 → fast 槽（foreach 循环变量定向 resync 用）。
        let slot_of_local: rustc_hash::FxHashMap<u32, u32> = l2
            .vars
            .iter()
            .enumerate()
            .filter_map(|(vi, v)| {
                let fs = param_slot.get(&(vi as u32))?;
                Some((v.const_idx.checked_sub(consts_len2)?, *fs))
            })
            .collect();
        // foreach info → [(fast_slot, name_h)]（循环变量定向 resync 表；
        // 无 fast 槽的循环变量不在表内——其读取走宿主路由）。键 = l3
        // 发射口径的 info id（统一表开启时 +infos_pfx）。
        let mut foreach_var_handles: rustc_hash::FxHashMap<u32, Vec<(u32, i32)>> =
            rustc_hash::FxHashMap::default();
        for ii in 0..code.foreach_info_len() {
            if let Some(fi) = code.foreach_info(ii) {
                let list = fi
                    .groups
                    .iter()
                    .flatten()
                    .filter_map(|t| {
                        let slot = slot_of_local.get(&(t.slot? as u32))?;
                        let name_h =
                            crate::abi::const_handle(env.map_const(t.name_idx as u32)) as i32;
                        Some((*slot, name_h))
                    })
                    .collect();
                foreach_var_handles.insert(env.info_id(ii), list);
            }
        }
        let (has_slot_writes, resync_on) = {
            let (mut w, mut r) = (false, false);
            walk(l3, &mut |n| match n {
                L3::Instr(Instr::StoreVar { .. }) | L3::Instr(Instr::IncrVar { .. }) => w = true,
                L3::Instr(Instr::CallSite { .. }) => r = true,
                _ => {}
            });
            (w, r)
        };
        let fenv = Env {
            fast: Some(FastCtx {
                param_slot,
                nparams: np as u32,
                nslots: nvars as u32,
                slot_names: slot_names.clone(),
                foreach_var_handles,
                var_names: vnh,
                tmp64: nv + 3 + 2 * nf,
                slot_base: slot_base_local,
                has_slot_writes,
                fused_cmp: scan_fused_cmps(l3),
                resync_on,
                res_reg: std::cell::Cell::new(None),
                epoch: code.epoch,
                direct: {
                    let mut d = rustc_hash::FxHashMap::default();
                    for (site, _word_h) in &direct.self_sites {
                        d.insert(
                            *site,
                            DirectEdge {
                                wrap_idx: fast_impl_idx + 1,
                                entry_id: direct.self_entry_id,
                                argc: np as u32 + 1,
                            },
                        );
                    }
                    for (site, edge) in &direct.cross {
                        d.insert(*site, *edge);
                    }
                    d
                },
                self_entry_id: direct.self_entry_id,
            }),
            foreach_base: nv + 3,
            bool_base: fast_foreach_base + 2 * nf,
            kind: fast_foreach_base + 2 * nf + bregs,
            ic_base: nv + 4 + 2 * nf,
            iv_base: fast_foreach_base + 2 * nf + bregs + 1,
            fa: nv + 4 + 2 * nf + fb_ic + bregs + 2 + 2 * nf + fb_ic,
            fb: nv + 4 + 2 * nf + fb_ic + bregs + 2 + 2 * nf + fb_ic + 1,
            ..env
        };
        // fast_impl：局部 = run 布局（无参数移位）+ slot_base i32
        // + M2 缓存组（icache i64 × nvars、ivalid i32 × nvars）。
        let mut fb = Function::new(vec![
            (nv + 4 + 2 * nf + fb_ic, I64),    // +TMP64（resync 临时）+ icache
            (bregs + 2 + 2 * nf + fb_ic, I32), // +slot_base（i32 组首位）+ ivalid
            (2, ValType::F64),                 // C-float 暂存（fa/fb）
        ]);
        // 入口：slot_base = mem_base + PARAMS + fast_depth * PARAM_STRIDE
        emit_param_base(&mut fb, &fenv, slot_base_local);
        emit_node(l3, &fenv, &mut fb);
        fb.instruction(&Instruction::End);
        fast_impl = Some(fb);

        // proc_main wrapper：locals = 2 i32（saved_cur, param_base）
        // + 出口暂存（val i64 / rc i32）——结果对不能垫在 flush 栈下：
        // else-less if 的 then 分支不可弹出帧基以下操作数（join 高度
        // 不变式），必须先落 local。
        // 尾部 (1, I64) = refuel 结果暂存（local 7——handler_table 模式
        // 下充值逻辑搬进 wasm，需先落结果再判两次）。
        let fw_refuel_tmp = 7u32;
        let mut fw = Function::new(vec![(2, I32), (1, I64), (1, I32), (1, I64)]);
        // cur_proc 保存/设置 + fast_depth++（错误帧内外层判别 + 参数区切片下标）
        tpl!(&mut fw, &fenv, "wrap_init");
        // 深度闸（2026-12-03 fast 接线前置）：PARAMS 切片按 depth×128B
        // 增长，宿主共享缓冲按 depth≤500 尺寸化——超限递归若不挡，
        // PARAMS 写会越出缓冲末字（trap = 实例报废）。恢复 depth 与
        // cur_proc 后返回 (哨兵, STALE)：调用方 resolve_proc → 宿主
        // 分派 → interp 递归限制给规范错误。
        tpl!(&mut fw, &fenv, "wrap_depth_gate", 490, code::STALE);
        // 深度镜像（exec 钩子读）：直连深度闸 trips 后的嵌套层路由
        // interp——每层 2 次 JS 边界往返的交替会打穿宿主 nested-eval
        // 守卫（rsum 150+ 实证），镜像后钩子一次降档、其余层纯 interp。
        emit_depth_mirror(&mut fw, cfg);
        // C2b：帧协议入帧（handler_table 轨）——depth++/镜像/闸之后、
        // **参数拷贝之前**（frame_enter 负责 SCRATCH 实参就位：直连 =
        // 调用方句柄转挂，宿主 = 按 ctx 形参名读 interp 帧填入——次序
        // 颠倒会让参数拷贝读到陈旧/未转挂 SCRATCH，递归值错乱 STALE
        // 乒乓实证）。此时镜像 = 本帧深度。宿主分派同样入帧（词=0，
        // 帧 word=None；双帧锚定语义见 TODO C2b ④）。入帧失败 →
        // (哨兵, STALE)：调用方回落宿主分派。
        if cfg.handler_table {
            tpl!(
                &mut fw,
                &fenv,
                "wrap_frame_enter",
                direct.self_entry_id,
                np + 1,
                code::STALE
            );
        }
        // param_base = mem_base + PARAMS + depth * PARAM_STRIDE
        emit_param_base(&mut fw, &fenv, 4);
        // 拷贝实参（跳过 argv[0]——SCRATCH 暂存的是 dispatch_values 形状，
        // args[0] = 命令名）：mem[param_base + i*8] = mem[argv + (i+1)*8]
        for i in 0..np as u32 {
            tpl!(&mut fw, &fenv, "wrap_copy_param", i * 8, (i + 1) * 8);
        }
        // 局部段清零 [np, nvars)：上一同深度调用残留即脏帧。
        for i in np as u32..nvars as u32 {
            tpl!(&mut fw, &fenv, "wrap_clear_local", i * 8);
        }
        // 脏位掩码清零（切片末字）——同上，防残留（纯读单元免）。
        if has_slot_writes {
            tpl!(&mut fw, &fenv, "slot_clear", 4, cache::SLOT_MASK_OFF);
        }
        // fuel：扣 1，空 → refuel。成功（返回 0，fuel 已充值 chunk）
        // **继续执行**；失败（哨兵，pending 已置）→ 恢复栈 + (哨兵,
        // ERROR)。此前无条件返回 ERROR——fib 在第 ~1024 次调用（首个
        // chunk 耗尽）全体报「failed without pending」的根因。
        tpl!(&mut fw, &fenv, "wrap_fuel_dec_open");
        if cfg.handler_table {
            tpl!(&mut fw, &fenv, "wrap_refuel_handler", fw_refuel_tmp);
        } else {
            fw.instruction(&Instruction::Call(import::REFUEL));
        }
        tpl!(&mut fw, &fenv, "wrap_fuel_check", code::ERROR);
        // 尾调 fast_impl → [i64, i32] → 先落 local（val=5, rc=6）：
        // 后续 flush 的错误分支要发 (哨兵, ERROR)，若结果对垫在栈下，
        // else-less if 的 then 分支弹不到帧基以下操作数（join 高度
        // 不变式），必须经 local 中转。
        tpl!(&mut fw, &fenv, "wrap_tail_impl", fast_impl_idx);
        // lazy-flush 出口落盘：调用方 resync（dirty 门）从 interp 帧拉
        // 真值——本帧脏槽必须先落（uv2：p2 经 upvar 写 p1 的槽，写停
        // 在 p2 槽掩码里，不落则 p1 拉回旧值）。纯读单元免；掩码空
        // 早退——脏形状每调用只付一次 load+test。直连进入的单元
        //（DIRECT_FLAG 置位）无 interp 帧——名字写会落最外层帧，整
        // 段跳过（局部帧私有，随帧消亡）。
        if has_slot_writes {
            tpl!(&mut fw, &fenv, "wrap_flush_open");
            let mut on_fail = |f: &mut Function| emit_wrapper_abort(f, cfg, code::ERROR);
            emit_mask_flush_loop(&mut fw, 4, &slot_names, cfg.handler_table, &mut on_fail);
            tpl!(&mut fw, &fenv, "wrap_flush_close");
        }
        // C2b：帧协议退帧（handler_table 轨）——flush 之后、depth-- 之
        // 前：解值（本帧 arena）→ 弹本帧 → pending/exit/遥测向上传播 →
        // 值转挂调用方帧 arena → 回收本帧。ret = 转挂后句柄。
        if cfg.handler_table {
            tpl!(&mut fw, &fenv, "wrap_frame_retain");
        }
        // 恢复栈；透传返回。镜像回写（出口）：镜像反映退栈后的深度，
        // 防滞留高值把 exec 钩子后续 RunFast 永久降档。
        tpl!(&mut fw, &fenv, "wrap_final");
        fast_wrap = Some(fw);

        fast_meta = Some(crate::emit::FastMeta {
            nparams: np,
            epoch: code.epoch,
        });
    }

    let fast = match (fast_impl, fast_wrap, fast_meta) {
        (Some(fb), Some(fw), Some(meta)) => Some((fb, fw, meta)),
        _ => None,
    };
    EmittedUnit {
        run_body: body,
        fast,
    }
}

pub fn run(
    l3: &L3,
    l2: &L2,
    code: &ByteCode,
    cfg: &EmitConfig,
) -> (Vec<u8>, Option<crate::emit::FastMeta>) {
    let has_fast_probe = is_fast_eligible(l2, l3, code);
    let cur_site_global = if has_fast_probe { 7 } else { 3 };
    let emitted = emit_unit_bodies(
        l3,
        l2,
        code,
        cfg,
        import::FAST_IMPL,
        cur_site_global,
        &DirectSpec::default(),
        None,
    );
    let has_fast = emitted.fast.is_some();
    let import_mem = has_fast || cfg.import_memory;
    let types = build_types();
    let imports = build_imports(has_fast, cfg.import_memory, cfg.handler_table);

    let mut funcs = FunctionSection::new();
    funcs.function(ty::RUN);
    if has_fast {
        funcs.function(ty::PROC_IMPL);
        funcs.function(ty::PROC_MAIN);
    }
    let ver_idx = import::COUNT + 1 + if has_fast { 2 } else { 0 };
    funcs.function(ty::RUN);

    let mut globals = GlobalSection::new();
    globals.global(
        GlobalType {
            val_type: I32,
            mutable: true,
            shared: false,
        },
        &wasm_encoder::ConstExpr::i32_const(-1),
    );

    let mut exports = ExportSection::new();
    exports.export("run", ExportKind::Func, import::RUN);
    exports.export("rtcl_abi_version", ExportKind::Func, ver_idx);
    exports.export("cur_site", ExportKind::Global, if has_fast { 7 } else { 3 });
    exports.export("memory", ExportKind::Memory, 0);
    if has_fast {
        exports.export("proc_main", ExportKind::Func, import::FAST_IMPL + 1);
        exports.export("cur_proc", ExportKind::Global, 3);
    }

    let mut memory = MemorySection::new();
    if !import_mem {
        memory.memory(MemoryType {
            minimum: 1,
            maximum: None,
            memory64: false,
            shared: false,
            page_size_log2: None,
        });
    }

    let mut code_section = CodeSection::new();
    code_section.function(&emitted.run_body);
    let fast_meta = if let Some((fb, fw, meta)) = emitted.fast {
        code_section.function(&fb);
        code_section.function(&fw);
        Some(meta)
    } else {
        None
    };
    let mut ver_body = Function::new(vec![]);
    ver_body.instruction(&Instruction::I32Const(abi::ABI_VERSION));
    ver_body.instruction(&Instruction::End);
    code_section.function(&ver_body);

    let mut module = Module::new();
    module.section(&types);
    module.section(&imports);
    module.section(&funcs);
    if !import_mem {
        module.section(&memory);
    }
    module.section(&globals);
    module.section(&exports);
    module.section(&code_section);
    (module.finish(), fast_meta)
}

/// fast-tier 形状门（v1，MoonBit 式「热路径零宿主过渡」接受集）：
/// - params_aligned（精确参数个数 + slot 对齐种子）
/// - 所有 vars 都是参数（vars ⊆ params：cache 区协议不适用，全程
///   wasm local）
/// - 无循环/回边（BREAK/CONTINUE 出口协议未定义）、无 foreach
/// - 无宿主路由 op（EvalScript/EvalExpr/LappendVar/Concat/Foreach*——
///   需要 interp 帧在场）；Call/DynCall 允许（直呼 + 回落双分支）
/// bundle 布局期目标参数量查询（fast 闸同口径；跨成员直连的静态
/// argc 匹配用）。
pub(crate) fn fast_nparams(l2: &L2, l3: &L3, code: &ByteCode) -> Option<usize> {
    fast_gate_inner(l2, l3, code)
}

macro_rules! ft_diag {
    ($($t:tt)*) => {
        if crate::env_enabled("JIT_FT") {
            crate::diag_line(&format!($($t)*));
        }
    };
}

fn fast_gate_inner(l2: &L2, l3: &L3, code: &ByteCode) -> Option<usize> {
    use crate::ir::Instr;
    // 顶层 slot 单元（C4 重开）：foreach/lmap 已在编译侧排除
    //（eval.rs has_foreach → 非 slot 编译），分派中 lmap/continue 的
    // 体作用域分歧源已消除。既有 flush/resync 纪律覆盖全局别名。
    let np = match code.params_aligned {
        Some(np) => np,
        None => {
            ft_diag!("[gate] reject: params_aligned=None");
            return None;
        }
    };
    // VarSlot.const_idx 是**池相对**索引（name_handle 才加 CONST_BASE）——
    // local 伪常量段 = [consts_len, consts_len+locals)。此前误减
    // l2.const_base（=3）致 fib 的参数 n 被判非常量而拒绝。
    let consts_len = code.constants().len() as u32;
    let mut nvars = 0usize;
    for v in &l2.vars {
        let slot = match v.const_idx.checked_sub(consts_len) {
            Some(s) => s as usize,
            None => {
                ft_diag!("[gate] reject: var const_idx below consts_len (非局部变量)");
                return None;
            }
        };
        nvars = nvars.max(slot + 1);
    }
    if nvars > crate::abi::cache::MAX_SLOTS_PER_PROC {
        ft_diag!("[gate] reject: nvars={nvars} > cap");
        return None;
    }
    // site-cache 段容量（SITE_STRIDE/4 = 256 槽）：超长 proc 不 fast 化。
    if code.sites.len() > (crate::abi::cache::SITE_STRIDE / 4) as usize {
        return None;
    }
    // v3: loops allowed
    let mut bad: Option<&'static str> = None;
    walk(l3, &mut |n| {
        let L3::Instr(i) = n else { return };
        let b = match i {
            Instr::EvalScript { .. } => Some("eval_script"),
            Instr::EvalExpr { .. } => Some("eval_expr"),
            Instr::LappendVar { .. } => Some("lappend"),
            Instr::Concat { .. } => Some("concat"),
            // v4：foreach 语义全绿但 perf 回退 gate 收回——fast 臂每
            // 迭代 flush+bind+sync 三次宿主调用 ~200ns，interp 内联
            // foreach 直写槽 ~16ns/迭代（fe_bench 20k：fast 4.1ms vs
            // interp 0.32ms = 12×劣化；回落 interp=持平）。RTCL_JIT_
            // FE_FAST=1 重新放行（实验档，正确性已由本轮全绿背书）。
            Instr::ForeachStart { .. }
            | Instr::ForeachBind { .. }
            | Instr::ForeachStep { .. }
            | Instr::ForeachEnd { .. }
            | Instr::ForeachCollect { .. }
                if crate::env_value("RTCL_JIT_FE_FAST").as_deref() != Some("1") =>
            {
                Some("foreach")
            }
            // v3.1：BackedgeFuel 放行——emit_fuel 只用 fuel global(0) +
            // REFUEL import + check_sentinel，fast 模块全部可用
            // （fast refuel 闭包 = charge_step 循环，与经典同语义）。
            _ => None,
        };
        if b.is_some() && bad.is_none() {
            bad = b;
        }
    });
    if bad.is_some() {
        ft_diag!("[gate] reject: {}", bad.unwrap());
        return None;
    }
    // v5：循环体内 CallSite 拒绝——每迭代 CallSite 协议（flush + 宿主
    // 分派 + dispatch 后无条件 dirty→resync）~300-500ns，interp 的
    // DynCall/内联分派 ~190ns：dispatch 密集循环 fast 净亏 2.7×
    //（tc lindex 循环实测）。回落 exec_bytecode = interp 平价。
    // proc 互调循环（call_indirect 无 resync）理论可赢——无实测证据
    // 前一并拒绝，出现反例再细分。
    // aggressive（wasm/RTCL_JIT_AGGRESSIVE=1）：解释器基线 wasm 化
    // 后反转，平价形状按用户指令保留 JIT 路径，不拒绝。
    if !crate::aggressive_tier() && callsite_in_loop(l3) {
        ft_diag!("[gate] reject: callsite-in-loop");
        return None;
    }
    Some(np)
}

/// L3 循环（含循环内 If/Block 嵌套）体内是否有 CallSite。
pub(crate) fn callsite_in_loop(n: &L3) -> bool {
    fn has_call(m: &L3) -> bool {
        match m {
            L3::Instr(Instr::CallSite { .. }) => true,
            L3::Seq(items) => items.iter().any(has_call),
            L3::If { then_, else_, .. } => has_call(then_) || has_call(else_),
            L3::Block { body, .. } => has_call(body),
            _ => false,
        }
    }
    match n {
        L3::Loop { body, .. } => has_call(body),
        L3::Seq(items) => items.iter().any(callsite_in_loop),
        L3::If { then_, else_, .. } => callsite_in_loop(then_) || callsite_in_loop(else_),
        L3::Block { body, .. } => callsite_in_loop(body),
        _ => false,
    }
}

fn count_foreach(l3: &L3) -> u32 {
    let mut max = 0u32;
    walk(l3, &mut |n| {
        let L3::Instr(i) = n else { return };
        let c = match i {
            Instr::ForeachStart { counter, .. }
            | Instr::ForeachBind { counter, .. }
            | Instr::ForeachStep { counter, .. } => *counter + 1,
            _ => 0,
        };
        max = max.max(c);
    });
    max
}

fn count_bregs(l3: &L3) -> u32 {
    // 布尔寄存器数量 = lower 分配数；从 L3 中扫描最大 breg + 1。
    let mut max = 0u32;
    walk(l3, &mut |n| match n {
        L3::If { cond, .. } | L3::BrIf { cond, .. } => max = max.max(cond.0 + 1),
        L3::Instr(
            Instr::BoolTest { dst, .. }
            | Instr::ForeachEntry { b: dst, .. }
            | Instr::ForeachStep { b: dst, .. },
        ) => max = max.max(dst.0 + 1),
        _ => {}
    });
    max
}

pub(crate) fn walk(n: &L3, f: &mut impl FnMut(&L3)) {
    f(n);
    match n {
        L3::Seq(items) => items.iter().for_each(|i| walk(i, f)),
        L3::If { then_, else_, .. } => {
            walk(then_, f);
            walk(else_, f);
        }
        L3::Loop { body, .. } | L3::Block { body, .. } => walk(body, f),
        _ => {}
    }
}

/// Reg 操作数枚举（uses/defs 分计——非 SSA 即放弃融合）。
fn reg_use_def(i: &Instr, r: u32, uses: &mut usize, defs: &mut usize) {
    fn hit(x: u32, r: u32, n: &mut usize) {
        *n += usize::from(x == r);
    }
    match i {
        Instr::Const { dst, .. }
        | Instr::BoxFloat { dst, .. }
        | Instr::LoadVar { dst, .. }
        | Instr::IncrVar { dst, .. }
        | Instr::ForeachEnd { dst } => hit(dst.0, r, defs),
        Instr::Copy { dst, src }
        | Instr::EvalScript { dst, src, .. }
        | Instr::EvalExpr { dst, src, .. }
        | Instr::LappendVar { dst, src, .. } => {
            hit(dst.0, r, defs);
            hit(src.0, r, uses);
        }
        Instr::Concat { dst, srcs, .. } | Instr::CallSite { dst, srcs, .. } => {
            hit(dst.0, r, defs);
            srcs.iter().for_each(|x| hit(x.0, r, uses));
        }
        Instr::ForeachStart { srcs, .. } => srcs.iter().for_each(|x| hit(x.0, r, uses)),
        Instr::ForeachCollect { src } | Instr::StoreVar { src, .. } | Instr::SetResult { src } => {
            hit(src.0, r, uses)
        }
        Instr::Arith { dst, a, b, .. } | Instr::Cmp { dst, a, b, .. } => {
            hit(dst.0, r, defs);
            hit(a.0, r, uses);
            hit(b.0, r, uses);
        }
        Instr::Unary { dst, a, .. } => {
            hit(dst.0, r, defs);
            hit(a.0, r, uses);
        }
        Instr::BoolTest { v, .. } | Instr::BoolOfBool { v, .. } => hit(v.0, r, uses),
        _ => {}
    }
}

/// Cmp-BoolOfBool 融合扫描：同层相邻、v==dst、全单元 defs==1 且
/// uses==1（唯一读者就是紧随的转换）。
fn scan_fused_cmps(l3: &L3) -> rustc_hash::FxHashMap<u32, u32> {
    let mut out = rustc_hash::FxHashMap::default();
    fn go(n: &L3, root: &L3, out: &mut rustc_hash::FxHashMap<u32, u32>) {
        match n {
            L3::Seq(items) => {
                for w in items.windows(2) {
                    if let (
                        L3::Instr(Instr::Cmp { dst, .. }),
                        L3::Instr(Instr::BoolOfBool { dst: breg, v }),
                    ) = (&w[0], &w[1])
                    {
                        if v.0 == dst.0 {
                            let (mut uses, mut defs) = (0usize, 0usize);
                            walk(root, &mut |x| {
                                if let L3::Instr(i) = x {
                                    reg_use_def(i, dst.0, &mut uses, &mut defs);
                                }
                            });
                            if uses == 1 && defs == 1 {
                                out.insert(dst.0, breg.0);
                            }
                        }
                    }
                }
                for it in items {
                    go(it, root, out);
                }
            }
            L3::If { then_, else_, .. } => {
                go(then_, root, out);
                go(else_, root, out);
            }
            L3::Loop { body, .. } | L3::Block { body, .. } => go(body, root, out),
            _ => {}
        }
    }
    go(l3, l3, &mut out);
    out
}

fn emit_node(n: &L3, e: &Env, f: &mut Function) {
    match n {
        L3::Seq(items) => items.iter().for_each(|i| emit_node(i, e, f)),
        L3::If {
            cond, then_, else_, ..
        } => {
            f.instruction(&Instruction::LocalGet(e.b(cond.0)));
            f.instruction(&Instruction::If(BlockType::Empty));
            emit_node(then_, e, f);
            f.instruction(&Instruction::Else);
            emit_node(else_, e, f);
            f.instruction(&Instruction::End);
        }
        L3::Loop { body, .. } => {
            f.instruction(&Instruction::Block(BlockType::Empty));
            f.instruction(&Instruction::Loop(BlockType::Empty));
            emit_node(body, e, f);
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::End);
        }
        L3::Block { body, .. } => {
            f.instruction(&Instruction::Block(BlockType::Empty));
            emit_node(body, e, f);
            f.instruction(&Instruction::End);
        }
        L3::Br { depth, .. } => {
            emit_ins(f, Instruction::Br(*depth));
        }
        L3::BrIf {
            depth,
            cond,
            when_zero,
            ..
        } => {
            f.instruction(&Instruction::LocalGet(e.b(cond.0)));
            if *when_zero {
                f.instruction(&Instruction::I32Eqz);
            }
            f.instruction(&Instruction::BrIf(*depth));
        }
        L3::Instr(i) => emit_instr(i, e, f),
    }
}

/// 站点原文 eval 回退开关（启动读一次；CallProc 直连的逐 shape 对照）。
pub fn site_eval_fallback() -> bool {
    use std::sync::atomic::{AtomicBool, Ordering};
    static FLAG: AtomicBool = AtomicBool::new(false);
    static INIT: AtomicBool = AtomicBool::new(false);
    if !INIT.swap(true, Ordering::Relaxed) {
        FLAG.store(crate::env_enabled("RTCL_JIT_SITE_EVAL"), Ordering::Relaxed);
    }
    FLAG.load(Ordering::Relaxed)
}

/// 把 srcs 依次写入 SCRATCH 暂存区（offset = mem_base + SCRATCH + i*8）。
fn store_scratch_srcs(f: &mut Function, e: &Env, srcs: &[crate::ir::Reg]) {
    for (i, r) in srcs.iter().enumerate() {
        tpl0!(
            f,
            "st64_local_seq",
            (e.mem_base + cache::SCRATCH + (i as u32) * 8) as i64,
            r.0
        );
    }
}

fn check_sentinel(e: &Env, f: &mut Function, reg: u32, fail: u32) {
    tpl!(f, e, "check_sentinel_seq", reg, fail);
}

/// `rtcl.fail(id)` → i32 kind；kind==0（纯错误）→ return TCL_ERROR。
/// 其余 kind 由 CallSite 模板特判（break/continue 出口）。
fn fail_path(e: &Env, f: &mut Function, fail: u32) {
    tpl!(
        f,
        e,
        fast_sel(e, "fail_path_fast", "fail_path_classic"),
        fail
    );
}

/// C-float 操作数取值（§5）：Float rep → unbox_float；imm int →
/// f64.convert_i64_s 提升（Tcl 混合运算语义：int+float=float，转换
/// 舍入与 tclsh 的 int→double 一致）；其余（串 shimmer/bignum/整值
/// 句柄）→ br 宿主兜底。调用方块布局 [done, host, flt]——本片段内
/// 深度：imm=0, op=1, flt=2, host=3, done=4（$imm 内）。
///
/// **br 目标语义（2026-11-18 修正）**：br N = 跳到第 N 层块的末尾之后
/// 继续执行。宿主代码在 flt 的 End 之后、host 的 End 之内——所以要
/// **进入宿主代码**必须 br 到 flt 的 label（blk 内 = 3，op 内 = 1）；
/// br 到 host 的 label（4）会连宿主代码一起跳过 → dst 不写 → 返回
/// 操作数 a 原值（b1-b9 实证：`$r+1.0` 产出 1.5；imm_guard_br_slow 的
/// 「br 0 落慢路径 / br 1 跳过慢代码」历史注释同构验证）。
///
/// `exact_only`（比较语境）：tclsh 对 int vs double 比较**精确裁决**
/// （`9007199254740993 > 9007199254740992.0` = 1——wide/double 走
/// TclCompareTwoNumbers 精确路径，不做 double 收缩）；而 f64 提升会
/// 把 >2^53 的 imm 收缩成邻值 → 恒等分歧。故比较语境只放行 |v|<2^53
/// 的 imm（IEEE 精确域），其余落宿主。算术语境不设限：tclsh 的
/// int→double 算术提升同样舍入（`+0.0` 实证），convert 舍入一致。
fn emit_float_operand(f: &mut Function, r: u32, dst_f: u32, exact_only: bool) {
    let name = if exact_only {
        "float_operand_exact"
    } else {
        "float_operand_any"
    };
    tpl0!(f, name, r as i64, dst_f as i64);
}

fn tag_bool(f: &mut Function, dst: u32) {
    tpl0!(f, "tag_bool", dst as i64);
}

/// 回边 fuel：自减、耗尽调 `rtcl.refuel`（宿主充值 fuel global；
/// 返回 0=继续 / 2=预算耗尽哨兵）。
fn emit_fuel(e: &Env, f: &mut Function, fail: u32) {
    let name = if e.handler_table {
        "fuel_handler"
    } else {
        "fuel_plain"
    };
    tpl!(f, e, name, fail);
}

/// foreach 循环变量定向 resync：只把本 foreach 绑定的循环变量从
/// interp 拉回 fast 槽（bind 每迭代一次——全量 resync 的 nvars 次
/// sync_var 宿主调用让 fe_bench 20× 慢于 interp，定向后仅循环变量）。
/// 循环变量无 fast 槽（未进 param_slot）时跳过——其读取本就走宿主。
fn emit_resync_foreach(f: &mut Function, e: &Env, info: u32) {
    let Some(fc) = e.fast.as_ref() else {
        return;
    };
    if let Some(list) = fc.foreach_var_handles.get(&info) {
        for (fs, name_h) in list {
            tpl!(f, e, "resync_foreach_var", *name_h, *fs);
        }
    }
}

/// 槽重同步（CallSite dirty 门体 + ForeachBind 臂共用）：每 var 一次
/// sync_var（名字读或 0）写回槽——宿主侧改写的帧变量拉回 fast 槽。
/// dirty global 的置位/清除由调用方负责（bind 恒同步、CallSite 门控）。
fn emit_resync_slots(e: &Env, f: &mut Function) {
    let fc = e.fast.as_ref().expect("emit_resync_slots outside fast ctx");
    if crate::env_enabled("JIT_FT") {
        for (vi, v) in e.l2.vars.iter().enumerate() {
            let slot = fc.param_slot.get(&(vi as u32)).copied();
            crate::diag_line(&format!(
                "[resync-map] vi={vi} slot={:?} name_h={} const_idx={}",
                slot,
                fc.var_names.get(vi).copied().unwrap_or(-1),
                v.const_idx
            ));
        }
    }
    // 直连无帧单元（DIRECT_FLAG）：名字读走最外层 interp 帧——会拿
    // 别人的同名局部覆盖本帧私有槽。跳过同步，只清掩码（本帧无
    // interp 对应，无人可写其槽）。
    tpl!(f, e, "resync_direct_open");
    for (vi, _) in e.l2.vars.iter().enumerate() {
        let slot = fc.param_slot.get(&(vi as u32)).copied().unwrap_or(0);
        let name_h = fc.var_names.get(vi).copied().unwrap_or(0);
        tpl!(f, e, "resync_var", slot, name_h);
    }
    // 同步后槽 = interp 真值，脏位作废。
    tpl!(f, e, "resync_close");
}

/// 掩码 flush 主体（emit_slot_flush 与 proc_main 出口 wrapper 共用）：
/// 逐位检查 `SLOT_MASK`，命中即 set_var(name_h, 槽值)，失败回调后清掩码。
fn emit_mask_flush_loop(
    f: &mut Function,
    base_local: u32,
    slot_names: &[i32],
    handler_table: bool,
    on_fail: &mut impl FnMut(&mut Function),
) {
    for (slot, &name_h) in slot_names.iter().enumerate() {
        let name = if handler_table {
            "mask_flush_slot_ht"
        } else {
            "mask_flush_slot"
        };
        tpl0!(f, name, base_local, slot, name_h);
        on_fail(f);
        tpl0!(f, "mask_flush_slot_close");
    }
    tpl0!(f, "mask_clear_base", base_local);
}

/// 脏槽 flush：掩码逐位检查，命中即 set_var(名字, 槽值)（宿主帧对
/// 齐），随后清掩码。set_var 失败 → fail_path（pending 已由宿主置）。
/// 只在宿主可见边界发射：CallSite（命令分派/被调 upvar 读）与
/// proc_main 出口（调用方 resync 拉 interp 帧前必须落盘）。
fn emit_slot_flush(e: &Env, f: &mut Function, fail: u32) {
    let Some(fc) = e.fast.as_ref() else { return };
    if !fc.has_slot_writes {
        return; // 纯读单元：掩码恒 0，零发射
    }
    // 掩码空早退：一次 load+test（纯读形状每次调用边界 ~4 指令）。
    tpl!(f, e, "slot_flush_open", fc.slot_base);
    let mut on_fail = |f: &mut Function| fail_path(e, f, fail);
    emit_mask_flush_loop(
        f,
        fc.slot_base,
        &fc.slot_names,
        e.handler_table,
        &mut on_fail,
    );
    f.instruction(&Instruction::End); // $noflush
}

fn fast_slot<'a>(e: &'a Env<'_>, var: u32) -> Option<(&'a FastCtx, u32)> {
    let fc = e.fast.as_ref()?;
    Some((fc, *fc.param_slot.get(&var)?))
}

fn fast_sel<'a>(e: &Env, fast: &'a str, classic: &'a str) -> &'a str {
    if e.fast.is_some() {
        fast
    } else {
        classic
    }
}

fn emit_instr(i: &Instr, e: &Env, f: &mut Function) {
    match i {
        Instr::Const { dst, bits, what } => {
            // Handle 形常量（PushConst/PushConstWide）：bits = 句柄 =
            // const_handle(池相对 idx)——统一表开启时重映射到统一池
            //（arena 前缀预驻留口径同步，SessionTemplate 统一池）。
            let bits = match (what, e.remap) {
                (ConstWhat::Handle, Some(o)) => {
                    // idx < 0 = EMPTY_HANDLE（arena[2]，非池条目）→ 原样。
                    let idx = (bits >> 1) - abi::CONST_ARENA_BASE as i64;
                    if idx >= 0 {
                        crate::abi::const_handle(o.map_const(idx as u32))
                    } else {
                        *bits
                    }
                }
                _ => *bits,
            };
            f.instruction(&Instruction::I64Const(bits));
            f.instruction(&Instruction::LocalSet(dst.0));
        }
        Instr::Copy { dst, src } => {
            tpl0!(f, "local_copy_seq", dst.0, src.0);
        }
        Instr::BoxFloat { dst, v } => {
            tpl!(f, e, "box_float", v.to_bits() as i64, dst.0 as i64);
        }
        Instr::LoadVar { dst, var, fail } => {
            if let Some((_, slot)) = fast_slot(e, *var) {
                tpl!(f, e, "load_var_fast", dst.0, slot, *var, *fail);
                return;
            }
            tpl!(f, e, "load_var_classic", dst.0, *var, *fail);
        }
        Instr::StoreVar {
            src,
            var,
            keep: _,
            fail,
        } => {
            if let Some((_, slot)) = fast_slot(e, *var) {
                tpl!(f, e, "store_var_fast", src.0, slot);
                return;
            }
            tpl!(f, e, "store_var_classic", src.0, *var, *fail);
        }
        Instr::IncrVar {
            dst,
            var,
            amount,
            fail,
            site,
        } => {
            if let Some((_, slot)) = fast_slot(e, *var) {
                tpl!(f, e, "incr_var_fast", dst.0, slot, *var, *fail, *amount);
                return;
            }
            tpl!(f, e, "incr_var_classic", dst.0, *var, *fail, *amount, *site);
        }
        Instr::CallSite {
            dst,
            cmd_id,
            argc,
            fail,
            site,
            srcs,
            cont_back,
            brk_depth,
            cont_depth,
            esc,
            esc_depth,
            ..
        } => {
            emit_flush(e, f, *fail);
            emit_slot_flush(e, f, *fail);
            if let Some(fc) = &e.fast {
                store_scratch_srcs(f, e, srcs);
                let tail = fc
                    .direct
                    .get(site)
                    .filter(|ed| *argc as u32 == ed.argc && e.tail_sites.contains(&(*site, dst.0)));
                if let Some(ed) = tail {
                    let is_self = ed.entry_id == fc.self_entry_id;
                    tpl!(f, e, "tail_epoch");
                    if !is_self {
                        store_scratch_srcs(f, e, srcs);
                        tpl!(f, e, "tail_frame_replace", ed.entry_id, *argc, *site);
                    }
                    tpl!(f, e, "tail_fuel");
                    if is_self {
                        for j in 0..fc.nparams as usize {
                            if let Some(src) = srcs.get(j + 1) {
                                tpl!(f, e, "slot_store_seq", fc.slot_base, j, src.0);
                            }
                        }
                    } else {
                        for j in 0..fc.nparams as usize {
                            tpl!(f, e, "tail_cross_copy", j + 1);
                        }
                    }
                    for k in fc.nparams as usize..fc.nslots as usize {
                        tpl!(f, e, "slot_clear", fc.slot_base, k * 8);
                    }
                    tpl!(f, e, "clear_mask");
                    f.instruction(&Instruction::ReturnCall(ed.wrap_idx - 1));
                    f.instruction(&Instruction::End); // $tail_fallback
                }
                let direct_edge = fc.direct.get(site).filter(|ed| *argc as u32 == ed.argc);
                tpl!(f, e, "dispatch_epoch");
                if let Some(ed) = direct_edge {
                    tpl!(f, e, "depth_guard", DIRECT_DEPTH_LIMIT);
                    if e.handler_table {
                        tpl!(f, e, "word_mirror", *site);
                    }
                    tpl!(f, e, "direct_call", *argc, ed.wrap_idx, dst.0);
                } else {
                    tpl!(f, e, "slot_call", *site, *argc, dst.0);
                }
                tpl!(f, e, "fast_rc_check_tail", *fail);
                tpl!(f, e, "fast_fallback_head", *site, *argc, dst.0, *fail);
                if let Some(d) = brk_depth {
                    tpl!(f, e, "kind_br_if", 1, d + 2);
                }
                if let Some(d) = cont_depth {
                    if *cont_back {
                        tpl!(f, e, "kind_if_br_fuel", 2, d + 3, *fail);
                    } else {
                        tpl!(f, e, "kind_if_br", 2, d + 3);
                    }
                }
                if let Some(d) = esc_depth {
                    tpl!(f, e, "kind_if_br", 5, d + 3);
                } else if esc.is_some() {
                    tpl!(f, e, "kind_if_fast_ret", 5, code::CONTINUE);
                }
                tpl!(f, e, "fast_kind_returns");
                if fc.resync_on {
                    tpl!(f, e, "fast_resync_gate");
                } else {
                    tpl!(f, e, "fast_end_end");
                }
                return;
            }
            if site_eval_fallback() {
                tpl!(f, e, "classic_call_eval", *cmd_id, *site, *argc);
            } else {
                store_scratch_srcs(f, e, srcs);
                tpl!(f, e, "classic_call_argv", *argc, *site);
            }
            f.instruction(&Instruction::LocalSet(dst.0));
            invalidate_int_caches(e, f);
            tpl!(f, e, "classic_sentinel_head", dst.0, *fail);
            if let Some(d) = brk_depth {
                tpl!(f, e, "kind_br_if", 1, d + 1);
            } else {
                tpl!(f, e, "kind_if_i32_return", 1, code::BREAK);
            }
            if let Some(d) = cont_depth {
                if *cont_back {
                    tpl!(f, e, "kind_if_br_fuel", 2, d + 2, *fail);
                } else {
                    tpl!(f, e, "kind_if_br", 2, d + 2);
                }
            } else {
                tpl!(f, e, "kind_if_i32_return", 2, code::CONTINUE);
            }
            tpl!(f, e, "kind_if_i32_return", 6, code::STALE);
            if let Some(d) = esc_depth {
                tpl!(f, e, "kind_if_br", 5, d + 2);
            } else if esc.is_some() {
                tpl!(f, e, "kind_if_i32_return", 5, code::CONTINUE);
            }
            tpl!(f, e, "classic_kind_returns");
            tpl!(f, e, "classic_sentinel_end");
        }
        Instr::Arith {
            kind,
            dst,
            a,
            b,
            fail,
        } => emit_arith(*kind, dst.0, a.0, b.0, *fail, e, f),
        Instr::Cmp {
            cc,
            dst,
            a,
            b,
            fail,
        } => {
            let fused = e
                .fast
                .as_ref()
                .and_then(|fc| fc.fused_cmp.get(&dst.0))
                .copied()
                .map(|br| e.b(br) as i64)
                .unwrap_or(-1);
            let name = match (e.float_lane, cc) {
                (false, CmpOp::Lt) => "cmp_lt",
                (false, CmpOp::Gt) => "cmp_gt",
                (false, CmpOp::Le) => "cmp_le",
                (false, CmpOp::Ge) => "cmp_ge",
                (true, CmpOp::Lt) => "cmp_float_lt",
                (true, CmpOp::Gt) => "cmp_float_gt",
                (true, CmpOp::Le) => "cmp_float_le",
                (true, CmpOp::Ge) => "cmp_float_ge",
            };
            tpl!(f, e, name, a.0, b.0, dst.0, *fail, fused);
        }
        Instr::Unary { kind, dst, a, fail } => emit_unary(*kind, dst.0, a.0, *fail, e, f),
        Instr::BoolOfBool { dst, v } => {
            if e.fast
                .as_ref()
                .is_some_and(|fc| fc.fused_cmp.contains_key(&v.0))
            {
                return;
            }
            tpl!(f, e, "bool_of_bool", v.0, dst.0);
        }
        Instr::BoolTest { dst, v, fail } => {
            tpl!(f, e, "bool_test", v.0, dst.0, *fail);
        }
        Instr::Concat { dst, srcs, fail: _ } => {
            store_scratch_srcs(f, e, srcs);
            tpl!(f, e, "concat_tail", srcs.len(), dst.0);
        }
        Instr::ForeachStart {
            info,
            ngroups: _,
            counter,
            srcs,
            fail,
        } => {
            store_scratch_srcs(f, e, srcs);
            emit_flush(e, f, *fail);
            emit_slot_flush(e, f, *fail);
            tpl!(
                f,
                e,
                "foreach_start_tail",
                *info,
                *counter,
                srcs.len(),
                *fail
            );
            emit_resync_foreach(f, e, e.info_id(*info));
        }
        Instr::ForeachEntry { counter, b } => {
            tpl!(f, e, "foreach_entry", *counter, b.0);
        }
        Instr::ForeachStep { counter, b } => {
            tpl!(f, e, "foreach_step", *counter, b.0);
        }
        Instr::ForeachBind {
            info,
            counter,
            fail,
        } => {
            emit_flush(e, f, *fail);
            emit_slot_flush(e, f, *fail);
            tpl!(f, e, "foreach_bind_tail", *info, *counter, *fail);
            emit_resync_foreach(f, e, e.info_id(*info));
        }
        Instr::ForeachCollect { src } => {
            tpl!(f, e, "foreach_collect_call", src.0);
        }
        Instr::ForeachEnd { dst } => {
            tpl!(f, e, "foreach_end_call", dst.0);
        }
        Instr::EvalScript { dst, src, fail } => {
            tpl!(f, e, "eval_script", src.0, dst.0, *fail);
        }
        Instr::EvalExpr { dst, src, fail } => {
            tpl!(f, e, "eval_expr", src.0, dst.0, *fail);
        }
        Instr::LappendVar {
            dst,
            src,
            var,
            fail,
        } => {
            tpl!(f, e, "lappend_var", src.0, dst.0, *fail, *var);
        }
        Instr::SetSite(k) => {
            if e.fast.is_none() {
                tpl!(f, e, "set_site", *k);
            }
        }
        Instr::SetResult { src } => {
            if let Some(fc) = &e.fast {
                fc.res_reg.set(Some(src.0));
            } else {
                f.instruction(&Instruction::LocalGet(src.0));
                e.call(f, import::SET_RESULT, ty::SET_RESULT, funs::SET_RESULT);
            }
        }
        Instr::ReturnCode { code } => {
            if e.fast.is_some() {
                tpl!(f, e, "return_fast", *code);
            } else {
                tpl0!(f, "return_classic", *code);
            }
        }
        Instr::Fail { fail } => {
            tpl!(f, e, fast_sel(e, "fail_fast", "fail_classic"), *fail);
        }
        Instr::FlowExit { code, fail } => {
            tpl!(
                f,
                e,
                fast_sel(e, "flow_exit_fast", "flow_exit_classic"),
                *fail,
                *code
            );
        }
        Instr::Exit { code } => {
            tpl!(f, e, fast_sel(e, "exit_fast", "exit_classic"), *code);
        }
        Instr::BackedgeFuel { fail } => emit_fuel(e, f, *fail),
        Instr::EpochCheck { at_entry } => {
            let name = if *at_entry {
                "epoch_entry"
            } else {
                fast_sel(e, "epoch_backedge_fast", "epoch_backedge_classic")
            };
            tpl!(f, e, name);
        }
    }
}

fn call_binary_op(op: BinOp, a: u32, b: u32, dst: u32, fail: u32, e: &Env, f: &mut Function) {
    tpl!(f, e, "call_binary_op_seq", op as i32, a, b, dst, fail);
}

/// M2 slot 缓存整表失效：caching=1→0 的宿主 import（binary_op/call/
/// call_argv/foreach_start/foreach_bind/eval_script/eval_expr/
/// lappend_var）执行后，interp 变量可能已被任意改写——所有 ivalid
/// 清零。此后 LoadVar/StoreVar 的 host 臂逐 op 重新镜像 icache。
/// classic-only（fast tier 无 caching 语义，e.fast 判别）。
fn invalidate_int_caches(e: &Env, f: &mut Function) {
    if e.fast.is_some() {
        return;
    }
    for var in 0..e.l2.vars.len() as u32 {
        tpl!(f, e, "invalidate_cache_local", var);
    }
}

/// 缓存 flush：dirty 槽写回宿主（host set_var 全语义含 trace 触发）。
fn emit_flush(e: &Env, f: &mut Function, fail: u32) {
    if e.l2.vars.is_empty() {
        return;
    }
    tpl!(f, e, "flush_open");
    for k in 0..e.l2.vars.len() as u32 {
        tpl!(f, e, "flush_var", k, fail);
    }
    f.instruction(&Instruction::End);
}

fn emit_unary(kind: BinOp, dst: u32, a: u32, fail: u32, e: &Env, f: &mut Function) {
    let name = if e.float_lane && kind == BinOp::Neg {
        "unary_neg_float"
    } else {
        match kind {
            BinOp::Neg => "unary_neg",
            BinOp::Not => "unary_not",
            BinOp::BitNot => "unary_bitnot",
            _ => unreachable!("unary kind"),
        }
    };
    tpl!(f, e, name, a, dst, fail);
}

/// C-float（§5）可走 f64 内联的二元集：加减乘除（IEEE 直算）+ 全比较
/// （NaN/Inf = IEEE754 = C double）。pow 走宿主（transcendental 永远
/// 宿主，ULP 单一事实来源）；div-int 的 floor 语义留在 int 快臂。
fn float_capable(kind: BinOp) -> bool {
    matches!(kind as u32, 0..=4 | 14..=19)
}

fn emit_arith(kind: BinOp, dst: u32, a: u32, b: u32, fail: u32, e: &Env, f: &mut Function) {
    if matches!(kind, BinOp::Pow | BinOp::StrEq | BinOp::StrNe) {
        call_binary_op(kind, a, b, dst, fail, e, f);
        return;
    }
    let suffix = match kind {
        BinOp::Add => "add",
        BinOp::Sub => "sub",
        BinOp::Mul => "mul",
        BinOp::Div => "div",
        BinOp::Mod => "mod",
        BinOp::BitAnd => "bitand",
        BinOp::BitOr => "bitor",
        BinOp::BitXor => "bitxor",
        BinOp::Shl => "shl",
        BinOp::Shr => "shr",
        BinOp::Eq => "eq",
        BinOp::Ne => "ne",
        BinOp::And => "and",
        BinOp::Or => "or",
        _ => unreachable!("arith kind"),
    };
    let float = e.float_lane && float_capable(kind);
    let slow = u32::from(float);
    let name = if float {
        format!("arith_float_{suffix}")
    } else {
        format!("arith_{suffix}")
    };
    tpl!(f, e, &name, a, b, dst, e.scratch, slow, slow + 1, fail);
}
