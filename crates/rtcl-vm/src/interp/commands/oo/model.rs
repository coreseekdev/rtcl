//! TclOO data model: unified `OoObject` + `ClassPart`, `NameInterner`/`NameMap`,
//! converged `OoCaches`, `ActiveMethod`, and `OoState`.

use super::*;

// ── data model ─────────────────────────────────────────────────────────

/// How a defined method executes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MethodKind {
    /// Ordinary Tcl body.
    Tcl,
    /// `forward name cmd ?arg...?` — dispatches `cmd prefix ?callargs...?`.
    Forward { cmd: String, prefix: Vec<String> },
    /// Core behaviour reached through the chain (`create`, `new`, `destroy`).
    Builtin(&'static str),
    /// oo::Slot 槽操作（-clear/-append/…）与槽级核心方法（Get/Set/
    /// Resolve/ResolveClass/unknown）——methodtype 形
    /// `core method: <name> slot`（oo21 sl8 钉形，无引号带 slot 尾词）。
    Slot(&'static str),
    /// oo::Slot 实例的 Get/Set/Resolve 存取适配器（tclOODefineCmds.c
    /// TclNewInstanceMethod 的 getterType/setterType/resolverType，
    /// oo-34 机制映射）：methodtype 形 `core method: <slot 名> Getter|
    /// Setter|Resolver`（oo34 钉形，无引号无 slot 尾词）。`slot` =
    /// slot 对象键的 `NameId`（渲染时取驻留名）；`word` = 定义语境存
    /// 储位（filter/mixin/superclass/variable），读写经 define_stack
    /// 顶目标（ClassFilter_Get 的 GetClassDefineCmdContext 同构）；
    /// `which`：0=Getter 1=Setter 2=Resolver。
    SlotAccessor {
        slot: u32,
        word: &'static str,
        which: u8,
    },
    /// TIP 558 标准属性访问器（tclOOProp.c Configurable_Getter/Setter
    /// 对应物，GetterType/SetterType——clientData = 属性名）：读/写
    /// **对象命名空间**变量 `var`。`<ReadProp-x>`/`<WriteProp-x>` 由
    /// `property` 定义词装配（有用户脚本时装配 proc 方法代替）。
    /// `is_getter`：true = Getter（0 参），false = Setter（1 参 value）。
    PropAccessor { var: String, is_getter: bool },
}

/// [`MethodKind::SlotAccessor`] 的面别（Getter/Setter/Resolver）。
pub(crate) const SLOT_GETTER: u8 = 0;
pub(crate) const SLOT_SETTER: u8 = 1;
pub(crate) const SLOT_RESOLVER: u8 = 2;

/// 方法 proc 体 memo 的一条构建：`(owner vars 快照, method 名, 定义,
/// 各实例命名空间的 prelink links)`。
///
/// The assembled+compiled [`ProcDef`] depends only on (the invoked
/// method name, the def's params/body, the compile-time shadow surface)
/// — NOT on the instance namespace — so one build serves every instance
/// of the class.  Only the `variable` prelink list resolves per instance
/// (each `::oo::ObjN` links its own names), and those ride a per-
/// namespace map beside the shared def.  Keying whole entries by
/// namespace (the old form) thrashed the 4-slot Vec once a class grew
/// more than 4 live instances — every call paid a full ProcDef rebuild +
/// recompile + a shadow scan over the whole command table (the
/// task/ooperf O(surviving objects) dispatch degradation).
/// The method NAME rides the identity: `renamemethod` moves the same
/// `MethodDef` under a new name, and the arity text's `params[0]` must
/// name the invoked method.  The vars snapshot is by `Rc` identity: a
/// `variable` declaration replaces the vector wholesale and bumps
/// `mutation_ctr` (retiring the chain memo that could hold the old
/// identity), so stale-identity entries become unreachable.
#[derive(Debug, Clone)]
pub(crate) struct ProcMemoEntry {
    pub(super) vars: Option<Rc<[String]>>,
    /// TIP 500 private-variable snapshot (Rc identity, like `vars`).
    pub(super) private: Option<Rc<[(String, usize)]>>,
    pub(super) method: u32,
    /// Assembled+compiled ProcDef — instance-namespace independent,
    /// shared by every instance of the owner (never written back: OO
    /// statics are always empty, so `call_proc`'s `Rc::make_mut`
    /// write-back cannot fire; a stale-epoch unit recompiles at the
    /// call gate, same as a named proc's).
    pub(super) def: Rc<ProcDef>,
    /// Method-level `variable` specs (shared, instance-independent):
    /// declared names minus parameter-bound names + the frame slot each
    /// occupies in the compiled body.  Per-instance resolution
    /// (`::oo::ObjN::v` string math) happens at frame install on a stack
    /// buffer — no per-instance map is kept resident.
    pub(super) var_specs: Rc<[crate::interp::MethodVarSpec]>,
    /// Hot-cache of per-instance resolved prelink lists (bounded, 2-hit
    /// promoted via `last_miss_ns`): a single-pass sweep over N objects
    /// uses `Direct` with zero cache allocations, while any hot repeated
    /// instance promotes into `hot_links` on its second call.
    pub(super) hot_links: std::collections::VecDeque<(u32, Rc<[crate::interp::PrelinkEntry]>)>,
    pub(super) last_miss_ns: Option<u32>,
}

/// Hot-links entries kept per [`ProcMemoEntry`].
pub(super) const PROC_HOT_LINKS_MAX: usize = 8;

/// Capped evict-oldest on the (method, vars-identity) key: a
/// `renamemethod` alternating two names (and a `variable`
/// redeclaration) each keep their own build instead of ping-ponging a
/// single slot.  Alternating *instances* no longer need separate
/// entries — the def is shared and only the per-ns links rotate.
pub(super) type ProcMemo = std::collections::VecDeque<ProcMemoEntry>;
pub(super) const PROC_MEMO_MAX: usize = 4;

/// The [`MethodDef::head_cache`] cell: (typed name's `Value`, method
/// `NameId`, the two head Values [typed, method]).
pub(super) type HeadCache = (Value, u32, Value, Value);

/// A method definition (own methods, forwards, constructors, destructors).
#[derive(Debug, Clone)]
pub(crate) struct MethodDef {
    /// Shared (immutable once defined): chain building / `chain.to_vec()`
    /// / constructor clones bump references instead of copying every
    /// parameter name per method call.
    pub params: Rc<[(String, Option<String>)]>,
    /// Method body text interned in `OoState::interner` (`NameId`).
    pub body: u32,
    pub exported: bool,
    /// TIP 500 TRUE_PRIVATE_METHOD 位（oo-39 机制映射）：`private
    /// { method … }` / `method -private` 声明的真私有方法——`my` 调用
    /// 语境（contextCls/contextObj = 调用方声明类/对象）在**自有方法
    /// 表恰好命中语境类**时优先入链（AddPrivatesFromClassChain…），
    /// 外部公用调用按非导出处理。
    pub private: bool,
    pub kind: MethodKind,
    /// X15/info-frame 定义点锚定（oo-22 机制映射）：`method` 定义词的
    /// 体词字面量 provenance（文件 + 体基线）——tclsh 的 procPtr 缓存
    /// 体位置；`None` = 运行时构造（合成/引导方法，type proc 形）。
    pub src: Option<(std::rc::Rc<str>, usize)>,
    /// Compiled form of the assembled method [`ProcDef`], memoised (see
    /// `memoised_proc_def`): entries keyed `(owner `variable` snapshot
    /// identity, invoked method name)`, each carrying the def PLUS a
    /// per-instance-namespace map of prelink lists — the def itself is
    /// namespace-independent and shared by every instance of the class.
    /// `Rc<RefCell<..>>` so chain
    /// clones share one cell; a redefinition installs a fresh `MethodDef`
    /// (fresh cell), retiring the memo with its inputs.  The vars snapshot
    /// is the `link_prefix` input — a `variable` declaration change
    /// rebuilds (the `define` word also bumps `mutation_ctr`, retiring the
    /// chain memo with it).  A hit hands the frame-prelink list back as an
    /// `Rc`, so a method call allocates nothing for its `variable` links.
    // perf-lint:expect(PERF003, reason = "interp-local interior mutability behind &self accessors — single-threaded by Interp contract")
    pub proc_memo: Rc<RefCell<ProcMemo>>,
    /// Cached argument head for the invoked method: (the typed name's
    /// `Value`, the method name's `Rc`, the two head Values [typed,
    /// method]).  The typed name varies per CALL SITE (`c` vs `::c`) and
    /// the method name varies per `renamemethod` (the moved `MethodDef`
    /// keeps this cell); the hit test is `Value::same_allocation` plus
    /// `Rc::ptr_eq` on the method — pointer compares, since values are
    /// immutable and the cache keeps its own handles alive (no string
    /// compare, no `to_string` on the miss path).  Cold on misses.
    pub head_cache: RefCell<Option<HeadCache>>,
}

/// A fresh [`MethodDef::proc_memo`] cell.
// perf-lint:expect(PERF003, reason = "interp-local interior mutability behind &self accessors — single-threaded by Interp contract")
pub(super) fn fresh_memo() -> Rc<RefCell<ProcMemo>> {
    Rc::new(RefCell::new(std::collections::VecDeque::new()))
}

/// Whose definition a chain entry comes from.  `variable` linking and
/// `self class` follow this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Owner {
    /// The object's own per-object table.
    Object,
    /// A class in the resolution order (`NameId`; its `variable`s, not its
    /// superclass's, are linked).
    Class(u32),
}

/// D-43（errorInfo 族）：OO 方法/构造器/析构器帧的错误出口帧——
/// tclsh 形状 `(class "::K" method "m" line N)` / `(class "::A"
/// destructor line N)`（method 带引号，destructor/constructor 不带）。
/// 类 = 当前 ActiveMethod 链条目的 owner（定义类）。非 OO 帧（或
/// 对象自有方法）返回 None 回落 procedure 帧。
pub(crate) fn oo_method_exit_tag(interp: &Interp) -> Option<String> {
    if !oo_method_frame(interp) {
        return None;
    }
    let a = interp.oo.active.last()?;
    let method = interp.oo.name_of(a.method);
    match a.chain.get(a.index)?.owner {
        Owner::Class(cid) => {
            let c = interp.oo.name_of(cid);
            Some(match method {
                "destructor" => format!("class \"{}\" destructor", c),
                "constructor" => format!("class \"{}\" constructor", c),
                m => format!("class \"{}\" method \"{}\"", c, m),
            })
        }
        Owner::Object => Some(format!(
            // 对象自有方法（oo::objdefine）：tclsh 出口帧用对象名——
            // `(object "::oo::Obj12" method "m" line N)`。
            "object \"{}\" method \"{}\"",
            interp.oo.name_of(a.obj),
            method
        )),
    }
}

/// 当前帧的 OO 帧键（misc.rs info frame 的 method/class|object 面，
/// oo-22 机制映射）：Some((方法名, "class"|"object", owner 名))——
/// 判据 = ActiveMethod 顶条帧仍在栈（oo_method_frame 同构）。
pub(crate) fn oo_frame_keys(interp: &Interp) -> Option<(String, &'static str, String)> {
    // D4（oo-1.18.4/5 钉形 oo_del1 d7）：定义脚本体**不产** OO 帧键——
    // oracle 的 oo::define 语境经 TclPushStackFrame 压栈求值，脚本内命令
    // 的 CmdFrame 不挂方法体帧的 ExtraFrameInfo（`next {info frame 0}` =
    // `type eval line 1`，无 method/class 键）。define_stack 非空 = 在
    // 定义脚本体内（run_define_script 推栈）。
    if !interp.oo.define_stack.is_empty() {
        return None;
    }
    let a = interp.oo.active.last()?;
    if a.frame_depth + 1 != interp.frames.len() {
        return None;
    }
    let method = interp.oo.name_of(a.method).to_string();
    match a.chain.get(a.index)?.owner {
        Owner::Class(cid) => Some((method, "class", interp.oo.name_of(cid).to_string())),
        Owner::Object => Some((method, "object", interp.oo.name_of(a.obj).to_string())),
    }
}

/// 指定帧栈位（frames 下标）的 OO 方法语境键（oo-22.3-6 机制扩展，
/// tclCmdIL.c TclInfoFrame 的 procPtr->cmdPtr ExtraFrameInfo 律：
/// ExtraFrameInfo 挂在**方法体帧**上——任意帧位的命令帧，其所属
/// CallFrame 是 OO 方法实现帧时都产出 method/class|object 键，如
/// `info frame -1`（dump 的调用方 = Work 体帧）。同帧位多语境
/// （next 链逐条目推栈）取栈顶 = 最内实现。
pub(crate) fn oo_frame_keys_at(
    interp: &Interp,
    frames_idx: usize,
) -> Option<(String, &'static str, String)> {
    let a = interp
        .oo
        .active
        .iter()
        .rev()
        .find(|a| a.frame_depth == frames_idx)?;
    let method = interp.oo.name_of(a.method).to_string();
    match a.chain.get(a.index)?.owner {
        Owner::Class(cid) => Some((method, "class", interp.oo.name_of(cid).to_string())),
        Owner::Object => Some((method, "object", interp.oo.name_of(a.obj).to_string())),
    }
}

/// 当前出口帧是否为 OO 方法实现帧（类或对象自有方法，含 `next` 目标
/// 帧）。CALL 条目抑制与出口帧 tag 共用同一判据：调用帧仍在栈上
/// （len = depth + 1，与 cleanup_active 的 depth >= len 弹出判据互补）。
pub(crate) fn oo_method_frame(interp: &Interp) -> bool {
    interp
        .oo
        .active
        .last()
        .map(|a| a.frame_depth + 1 == interp.frames.len())
        .unwrap_or(false)
}

// ── 协程 OO 语境冻结/回放（oo-22.3-6，Bug 87271f7cd6）──────────────────
// tclsh 机制映射（tclOOMethod.c ProcedureMethod 的 Command cmd +
// ExtraFrameInfo efi）：方法体的 procPtr->cmdPtr 指向随方法走的隐命令，
// 其 clientData 携带 method/class|object 帧信息面——协程挂起（yield）
// 时帧链随记录冻结，`my`/`next` 的私有语境与 info frame 的 OO 键在
// resume 回放时照常可见。rtcl 的对应物 = ActiveMethod 栈随帧链同进同
// 出：挂起摘出（frame_depth 平移到记录坐标），恢复回栈（平移回栈坐标）。
// coro.rs 在挂起/恢复边界调用此对助手（单源）。

/// 摘出 `frames_base` 之上的全部活跃方法语境（挂起边界）。返回底→顶序
/// 的条目，frame_depth 已平移到记录坐标（0 = 记录帧链底）。
pub(crate) fn oo_ctx_suspend(interp: &mut Interp, frames_base: usize) -> Vec<ActiveMethod> {
    let mut moved: Vec<ActiveMethod> = Vec::new();
    while let Some(a) = interp.oo.active.last() {
        if a.frame_depth >= frames_base {
            let mut a = interp.oo.active.pop().unwrap();
            a.frame_depth -= frames_base;
            moved.push(a);
        } else {
            break;
        }
    }
    moved.reverse();
    moved
}

/// 回放冻结的方法语境（恢复边界）：frame_depth 平移回栈坐标后按原栈序
/// 压回。与 [`Self::oo_ctx_suspend`] 严格成对（终态路径的条目由 coro.rs
/// 以同函数摘出后丢弃）。
pub(crate) fn oo_ctx_resume(interp: &mut Interp, frames_base: usize, entries: Vec<ActiveMethod>) {
    for mut a in entries {
        a.frame_depth += frames_base;
        interp.oo.active.push(a);
    }
}

/// One resolvable link in a method chain.
#[derive(Debug, Clone)]
pub(crate) struct ChainEntry {
    pub owner: Owner,
    /// This entry's own method name (filter entries carry the *filter*'s
    /// name, not the dispatched target's).  `self method`, `self next`,
    /// `self target` and `self call` report the executing entry's
    /// identity, which tclOO tracks per chain entry (`methodPtr`).
    pub name: String,
    pub def: MethodDef,
    /// The owner's `variable` list (identity) as of chain construction,
    /// captured while the table entry was already at hand.  Sound to reuse
    /// while `mutation_ctr` is unchanged: the field's only writer
    /// (`oo::define variable`) swaps the Rc and bumps the counter, and
    /// chains handed out are stamped by it.  `None` (chains not from the
    /// stamp-checked memo) falls back to the per-call probe.
    pub vars: Option<Rc<[String]>>,
    /// DCM scope-0 internal (`::oo::object` core eval/variable/varname/
    /// `<cloned>`): a continuation for `next`, never a public entry point
    /// (the head entry rejects public dispatch → unknown chain).
    pub internal: bool,
    /// TIP 500 private variables declared by the entry's owner: (name,
    /// owning class/object creation id).  Method frames link `name` to the
    /// mangled object-namespace variable `<epoch> : <name>`.
    pub private_vars: Option<Rc<[(String, usize)]>>,
    /// filter 段条目旗（oo-14.7 机制映射：tclOOCall.c 链条目的 isFilter
    /// 位——`self filter`/`self target` 的语境判据；filter 段 = 前缀，
    /// 方法段条目恒 false）。
    pub is_filter: bool,
    /// filter 声明类（tclOOCall.c 的 filterDeclarer——AddClassFilters…
    /// 的 clsPtr；对象级 filter 声明 = None → `self filter` 报 object）。
    pub filter_declarer: Option<u32>,
}

/// Scope discriminant of a unified resolution-chain cache key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub(crate) enum ChainKind {
    /// Per-object chain (object with `extra` overrides), public dispatch.
    ObjPublic = 0,
    /// Per-object chain (object with `extra` overrides), private (`my`) dispatch.
    ObjPrivate = 1,
    /// Class-shared chain (plain instances with `is_plain_dispatch()`), public dispatch.
    ClassPublic = 2,
    /// Class-shared chain (plain instances with `is_plain_dispatch()`), private (`my`) dispatch.
    ClassPrivate = 3,
    /// Class constructor chain (`method == 0`; empty `Rc<Vec>` encodes "no constructor").
    Ctor = 4,
}

/// Flat resolution-chain cache key `(target NameId, method NameId, ChainKind,
/// ctx)`:
/// unifies the 5 former memos (`chain_memo*`, `class_chain_memo*`, `ctor_memo`)
/// into a single FxHash probe with zero per-object inner HashMap allocations.
/// `ctx` = TIP 500 私有调用语境（调用方声明类/对象的 NameId；0 = 无语境
/// ——公用调用与构造/析构链）：语境类的私有记录先序入链，链随语境变。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct ChainCacheKey {
    pub target: u32,
    pub method: u32,
    pub kind: ChainKind,
    pub ctx: u32,
}

/// Per-object override tables allocated lazily only when `oo::objdefine`
/// customises an individual instance (99.9% of instances have `extra: None`).
#[derive(Debug, Default, Clone)]
pub(crate) struct OoObjectExtra {
    /// Per-object mixins (canonical keys).
    pub mixins: Vec<String>,
    /// Per-object methods in definition order.
    pub methods: Vec<(String, MethodDef)>,
    /// Object-level filters（oo::objdefine o {filter ...}，D-41②）.
    pub filters: Vec<String>,
    /// Object-level hidden（oo::objdefine o {unexport m}，D-41⑤）.
    pub hidden: Vec<String>,
    /// 对象级空记录旗标面（见 [`ClassPart::exported_extra`]）。
    pub exported_extra: Vec<String>,
    /// 对象侧的同款提及名单（见 OoClass.mentioned）。
    pub mentioned: Vec<String>,
    /// `variable` declarations (definition order).  `Rc`: the method-call
    /// fast path memoises on this list's identity (a declaration replaces
    /// the whole vector, so a pointer compare detects it).
    pub variables: Option<Rc<[String]>>,
    /// TIP500 `private variable` 声明（见 [`OoClass.private_variables`]）。
    pub private_variables: Vec<String>,
    /// 9.1 `oo::configurable` 的属性存储（实例级，PropertyStorage 对应物）。
    pub properties: PropertyStorage,
}

/// Unified OO entity (32B inline): every plain object AND every class lives
/// in `OoState::objects`.  Per-object override tables (`oo::objdefine`,
/// `classmethod`) live lazily in [`OoObjectExtra`]; class-specific metadata
/// (superclasses, instance methods, constructor/destructor, …) lives in
/// [`ClassPart`] when `class_part.is_some()`.
#[derive(Debug, Clone)]
pub(crate) struct OoObject {
    /// Per-object namespace（`::oo::ObjN`）的 `NameId`（驻留 arena 下标）。
    /// 名以 `NameInterner` 单份存，实体只持 u32——无 `Rc<str>`、无计数。
    pub ns: u32,
    /// Canonical class key 的 `NameId`（普通实例为其类，类对象为其元类）。
    pub class: u32,
    /// Creation epoch（tclsh 的 `oPtr->creationEpoch`，TIP500）：与 ObjN
    /// 命名共用一个计数器（tclOO.c AllocateObject：指定 ns 形也是
    /// `++nsCount`）——`info object creationid` 的值。0 仅是占位，一切
    /// 创建路径必须显式赋值。
    pub epoch: usize,
    /// Per-object overrides (`oo::objdefine`), `None` for plain instances.
    pub extra: Option<Box<OoObjectExtra>>,
    /// Present iff this entity is a class (metaclass instance).
    pub class_part: Option<Box<ClassPart>>,
}

impl OoObject {
    #[inline]
    pub(crate) fn new(ns: u32, epoch: usize, class: u32) -> Self {
        Self {
            ns,
            class,
            epoch,
            extra: None,
            class_part: None,
        }
    }

    #[inline]
    pub(crate) fn new_class(ns: u32, epoch: usize, class: u32, part: ClassPart) -> Self {
        Self {
            ns,
            class,
            epoch,
            extra: None,
            class_part: Some(Box::new(part)),
        }
    }

    #[inline]
    pub(crate) fn is_class(&self) -> bool {
        self.class_part.is_some()
    }

    #[inline]
    pub(crate) fn as_class(&self) -> Option<&ClassPart> {
        self.class_part.as_deref()
    }

    #[inline]
    pub(crate) fn as_class_mut(&mut self) -> Option<&mut ClassPart> {
        self.class_part.as_deref_mut()
    }

    #[inline]
    pub(crate) fn extra_mut(&mut self) -> &mut OoObjectExtra {
        self.extra.get_or_insert_with(Default::default)
    }

    #[inline]
    pub(crate) fn mixins(&self) -> &[String] {
        self.extra.as_deref().map_or(&[], |e| e.mixins.as_slice())
    }

    #[inline]
    pub(crate) fn methods(&self) -> &[(String, MethodDef)] {
        self.extra.as_deref().map_or(&[], |e| e.methods.as_slice())
    }

    #[inline]
    pub(crate) fn filters(&self) -> &[String] {
        self.extra.as_deref().map_or(&[], |e| e.filters.as_slice())
    }

    #[inline]
    pub(crate) fn hidden(&self) -> &[String] {
        self.extra.as_deref().map_or(&[], |e| e.hidden.as_slice())
    }

    /// 对象级空记录旗标名单（export 非自有方法）。
    #[inline]
    pub(crate) fn exported_extra(&self) -> &[String] {
        self.extra
            .as_deref()
            .map_or(&[], |e| e.exported_extra.as_slice())
    }

    #[inline]
    // perf-lint:expect(PERF009, reason = "returns Rc identity for O(1) pointer-eq memo lookup")
    pub(crate) fn variables_opt(&self) -> Option<&Rc<[String]>> {
        self.extra.as_deref().and_then(|e| e.variables.as_ref())
    }

    #[inline]
    pub(crate) fn private_variables(&self) -> &[String] {
        self.extra
            .as_deref()
            .map_or(&[], |e| e.private_variables.as_slice())
    }

    #[inline]
    pub(crate) fn properties(&self) -> Option<&PropertyStorage> {
        self.extra.as_deref().map(|e| &e.properties)
    }

    /// True when this instance has no per-object overrides affecting
    /// method resolution, so it can share its class's instance chain memo.
    #[inline]
    pub(crate) fn is_plain_dispatch(&self) -> bool {
        match self.extra.as_deref() {
            None => true,
            Some(e) => e.mixins.is_empty() && e.methods.is_empty() && e.hidden.is_empty(),
        }
    }
}

/// Convert a `u32` `NameId` into a `perf_guard::SymId` (all IDs are 1-based `NonZeroU32`).
#[inline]
pub(super) fn to_sym_id(id: u32) -> perf_guard::SymId {
    perf_guard::SymId::from_u32(id).expect("valid non-zero OO NameId")
}

/// Pass the interned name for `id` alongside `&mut Interp` using a 64B stack buffer
/// (zero heap allocation for common names <= 64 bytes; zero `Box::leak`).
#[inline]
pub(super) fn with_oo_name<R>(
    interp: &mut Interp,
    id: u32,
    f: impl FnOnce(&mut Interp, &str) -> R,
) -> R {
    let s = interp.oo.name_of(id);
    let len = s.len();
    if len <= 64 {
        let mut buf = [0u8; 64];
        buf[..len].copy_from_slice(s.as_bytes());
        // SAFETY: `StringArena::get` always returns valid UTF-8.
        let copied = unsafe { core::str::from_utf8_unchecked(&buf[..len]) };
        f(interp, copied)
    } else {
        let owned = s.to_string();
        f(interp, &owned)
    }
}

/// Class-specific half of a unified [`OoObject`] entity (carried when
/// `OoObject::class_part` is `Some`).  The class-as-object's own namespace,
/// creation epoch, and per-object definitions (`oo::objdefine`, `classmethod`)
/// live on the enclosing [`OoObject`] — no parallel `obj_*` fields.
#[derive(Debug, Default, Clone)]
pub(crate) struct ClassPart {
    /// 所属类的真实 delegate 子对象规范名 `NameId`（`::oo::ObjN:: oo ::delegate`）。
    /// 核心引导类与 delegate 类自身为 `None`（不递归建子 delegate）。
    pub delegate: Option<u32>,
    pub superclasses: Vec<String>,
    /// Class-level mixins.
    pub mixins: Vec<String>,
    /// Methods of *instances* of this class.
    pub methods: Vec<(String, MethodDef)>,
    pub variables: Rc<[String]>,
    /// Names hidden by `unexport` of a method this class does not itself
    /// define (hides the inherited implementation).
    pub hidden: Vec<String>,
    /// Names **mentioned** by `export`/`unexport` for which no own method
    /// exists (tclsh 的 exportedMes/hiddenMes 记账)：`deletemethod`/
    /// `renamemethod` 遇到名单上的名字静默消费（oo7 d15/u2/n2），不在
    /// 名单上才报 `method X does not exist`（u5/u6/n3）。
    pub mentioned: Vec<String>,
    /// tclOO 空记录旗标面（ExportMethod/GetOrCreateMethod，oo-20 机制
    /// 映射）：本类 `export` 了**非自有**方法（核心私有方法 variable/
    /// varname/eval、继承方法）——空记录只持 PUBLIC 旗标，链引擎跳过
    /// 它但旗标反转更深处实现的可见性。rtcl 载体 = 强制可见名单。
    pub exported_extra: Vec<String>,
    pub constructor: Option<MethodDef>,
    pub destructor: Option<MethodDef>,
    /// `filter` names.
    pub filters: Vec<String>,
    /// TIP500 私有 `private variable` 声明（本类方法内经 `my` 可见，
    /// 不入标准 `variables` 清单——info class variables 不列）。
    pub private_variables: Vec<String>,
    /// 9.1 `oo::abstract` 产生的类：禁止直接 create/new，子类可实例化。
    pub abstract_class: bool,
    /// 9.1 `oo::singleton` 产生的类：new 返回唯一实例，create 不可用。
    pub singleton_class: bool,
    /// singleton 类的唯一实例（首次 new 后写入）。
    pub singleton_instance: Option<String>,
    /// 9.1 `oo::configurable` 产生的类：提供 property 定义方言 + configure。
    pub configurable: bool,
    /// 9.1 configurable 属性存储（类级，tclOOProp.c PropertyStorage 对应物）。
    pub properties: PropertyStorage,
    /// TIP524 定义命名空间（`definitionnamespace ?kind? ns` 设置）：
    /// `None` = 未设置（info class definitionnamespace → {}）。锁定值
    /// （oo::object 的 instance / oo::class 的 class）与用户设置同形。
    pub defns_class: Option<String>,
    pub defns_instance: Option<String>,
}

/// TIP 558 属性存储（tclOOProp.c PropertyStorage 对应物）：readable/
/// writable 列存**注册拼写**（`property` 词 = 带连字符 `-x`；slot
/// `-set` = 原词），SetPropertyList 去重保序；实现 = 方法表里的
/// `<ReadProp{存储名}>` / `<WriteProp{存储名}>`（GetImplNamesForProperty
/// 的拼写面——`property x` 的 `-x` → `<ReadProp-x>`；slot 原词 `a` →
/// `<ReadPropa>`）：标准访问器 = [`MethodKind::PropAccessor`]，用户
/// `-get`/`-set` 脚本 = proc 方法。
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct PropertyStorage {
    pub readable: Vec<String>,
    pub writable: Vec<String>,
}

impl PropertyStorage {
    /// 侧列去重写入（SetPropertyList：首次出现序保序去重）。
    pub(crate) fn set_list(&mut self, readable: bool, items: Vec<String>) {
        let mut uniq: Vec<String> = Vec::new();
        for it in items {
            if !uniq.contains(&it) {
                uniq.push(it);
            }
        }
        if readable {
            self.readable = uniq;
        } else {
            self.writable = uniq;
        }
    }

    /// 注册面（BuildPropertyList + TclOOInstall*Properties 对应物）：
    /// 按旗标把名字从/到侧列增删；有变化时返回 true。
    pub(crate) fn register(&mut self, name: &str, readable: bool, writable: bool) -> bool {
        let mut changed = false;
        for (side, on) in [
            (&mut self.readable, readable),
            (&mut self.writable, writable),
        ] {
            let present = side.iter().any(|s| s == name);
            if present && !on {
                side.retain(|s| s != name);
                changed = true;
            } else if !present && on {
                side.push(name.to_string());
                changed = true;
            }
        }
        changed
    }
}

/// A method execution in progress (`self`/`my`/`next` context).  The
/// chain is an `Rc` snapshot shared with the memo it came from: `next`
/// follows the chain as it was at INVOCATION time even across later
/// redefinitions (the old `to_vec` copy's semantics, without the copy).
#[derive(Debug, Clone)]
pub(crate) struct ActiveMethod {
    /// 对象规范名与调用方法名的 `NameId`（u32，无 `Rc<str>` / 无引用计数）。
    pub obj: u32,
    pub method: u32,
    pub chain: Rc<[ChainEntry]>,
    pub index: usize,
    /// `frames.len()` before the method's frame was pushed; the entry is
    /// live while `frames.len() > frame_depth`.
    pub frame_depth: usize,
    /// Eval-method context (TclOO_Object_Eval): no call frame is pushed,
    /// so the entry stays live at `frames.len() == frame_depth` while its
    /// body evaluates.
    pub virtual_frame: bool,
    /// The owning object was destroyed while this method frame was live:
    /// its chain references are gone, so `next` reports the exhausted
    /// form (oo-7.10).  `my`/`self` keep working off `obj`.
    pub chain_invalid: bool,
    /// 调用视图（TclOOInvokeContext 的 callPtr->flags 可见面）：true =
    /// 私有/`my` 语义（flags 无 PUBLIC 位），false = 公用对象命令。
    /// `next` 经此把视图贯穿到下一链条目（core unknown 的 must-be 清单
    /// 视图取此处——oo-24 机制映射）。
    pub private_view: bool,
    /// TIP 500 私有调用语境（调用方声明 owner；None = 无语境）——
    /// core unknown 的 must-be 清单语境（TclOOGetSortedMethodList 的
    /// callerObj/callerCls 面）经 `next` 贯穿。
    pub ctx: Option<Owner>,
    /// 本链 = 未命中回退的 unknown 链（tclOOCall.c 的 OO_UNKNOWN_METHOD
    /// 链旗标）：`self call` 描述符渲染时**全条目** kind 词 = "unknown"
    ///（TclOORenderCallChain 的链级旗标位，oo-call-3.x 钉形）。
    pub unknown_chain: bool,
}

/// Target of an open definition script / definition word.
#[derive(Debug, Clone)]
pub(crate) enum DefineTarget {
    /// `oo::define C` — the definition words describe C's instances.
    Class(String),
    /// `oo::objdefine X` — the words describe X as an object.
    Object(String),
}

/// Dispatcher-cache entry for the object dispatcher and `my` (see their
/// fast paths).  Validation is identity-and-stamp: the typed word and the
/// method word must be the *same allocations* (a const-pool literal, a
/// slot value re-cloned, or the `my` word — all stable across calls), the
/// resolution namespace the same `Rc`, and the mutation stamp live.
/// Those together imply `resolve_object_key`/`qualify` would recompute
/// the identical key and `chain_for` would hit its memo — so the hash
/// probes are skipped and the cached chain feeds `exec_chain_entry`.
/// Each dispatcher holds a two-entry set (two call sites, or two method
/// names alternating — the one-entry form thrashed, Round AB).
#[derive(Debug)]
pub(crate) struct OoCallCache {
    pub ns: u32,
    pub stamp: u64,
    pub typed: Value,
    pub method: Value,
    pub key: u32,
    pub method_id: u32,
    /// TIP 500 私有调用语境（调用方声明 owner 的 NameId；0 = 无语境）：
    /// `my` 链随语境变（语境类私有记录先序），缓存条目按值校验。
    pub ctx: u32,
    pub chain: Rc<[ChainEntry]>,
}

/// Bounded unified OO resolution/dispatch caches under a single mutation
/// generation (`OoState::mutation_ctr`).
pub(super) const CHAINS_CACHE_MAX: usize = 4096;
pub(super) const KEYS_CACHE_MAX: usize = 2048;

#[derive(Debug, Default)]
pub(crate) struct OoCaches {
    /// Unified resolution-chain memo: `(target, method, ChainKind) -> (gen, chain)`.
    pub chains: FxMapK<ChainCacheKey, (u64, Rc<[ChainEntry]>)>,
    /// Number of `ObjPublic`/`ObjPrivate` entries currently in `chains`
    /// (lets `on_detach` skip scanning `chains` for plain instances).
    pub obj_chain_count: usize,
    /// Shared empty chain reused for unknown-method probes and no-ctor classes.
    pub empty_chain: Rc<[ChainEntry]>,
    /// The object dispatcher's cache entry — single slot.
    pub obj_slot: Option<OoCallCache>,
    /// The `my` dispatcher's two-entry set (`my a` / `my b` recursion).
    pub my_slots: [Option<OoCallCache>; 2],
    /// Alternating fill cursor for [`Self::my_slots`].
    pub my_slot_next: u8,
    /// Flat `(ns_id, typed_id) -> (gen, canonical NameId u32)` memo.
    /// `RefCell` so `&Interp` read paths (`resolve_object_key`) can populate it.
    pub keys: RefCell<FxMapK<(u32, u32), (u64, u32)>>,
    /// True iff `keys` may contain an entry resolved in `::oo` (lets `[P new]`
    /// skip scanning `keys` in the common case).
    pub has_oo_ns_key: core::cell::Cell<bool>,
}

impl OoCaches {
    #[inline]
    pub(crate) fn get_chain(&self, key: ChainCacheKey, gen: u64) -> Option<Rc<[ChainEntry]>> {
        self.chains
            .get(&key)
            .filter(|(s, _)| *s == gen)
            .map(|(_, c)| Rc::clone(c))
    }

    pub(crate) fn put_chain(&mut self, key: ChainCacheKey, gen: u64, chain: Rc<[ChainEntry]>) {
        if self.chains.len() >= CHAINS_CACHE_MAX && !self.chains.contains_key(&key) {
            self.chains.clear();
            self.obj_chain_count = 0;
        }
        let is_obj = matches!(key.kind, ChainKind::ObjPublic | ChainKind::ObjPrivate);
        if self.chains.insert(key, (gen, chain)).is_none() && is_obj {
            self.obj_chain_count += 1;
        }
    }

    /// Release cached entries immediately on object/class destruction so
    /// destroyed objects' `MethodDef`s/Values are not pinned.
    pub(crate) fn on_detach(&mut self, kid: Option<u32>, was_class: bool) {
        self.obj_slot = None;
        self.my_slots = [None, None];
        if was_class {
            self.chains.clear();
            self.obj_chain_count = 0;
        } else if self.obj_chain_count > 0 {
            if let Some(id) = kid {
                let before = self.chains.len();
                self.chains.retain(|k, _| {
                    !(k.target == id
                        && matches!(k.kind, ChainKind::ObjPublic | ChainKind::ObjPrivate))
                });
                self.obj_chain_count = self
                    .obj_chain_count
                    .saturating_sub(before - self.chains.len());
            }
        }
        self.keys.borrow_mut().clear();
        self.has_oo_ns_key.set(false);
    }

    /// Clear every cached entry immediately (rename).
    pub(crate) fn clear_all(&mut self) {
        self.chains.clear();
        self.obj_chain_count = 0;
        self.obj_slot = None;
        self.my_slots = [None, None];
        self.keys.borrow_mut().clear();
        self.has_oo_ns_key.set(false);
    }

    /// Drop cached `::oo` namespace key resolutions on anonymous `[P new]`.
    #[inline]
    pub(crate) fn evict_oo_ns_keys(&self, oo_ns_id: u32) {
        if self.has_oo_ns_key.get() {
            self.keys.borrow_mut().retain(|(ns, _), _| *ns != oo_ns_id);
            self.has_oo_ns_key.set(false);
        }
    }
}

/// All OO state, hanging off [`Interp`].
#[derive(Debug, Default)]
pub(crate) struct OoState {
    /// 跨子解释器共享的 `::oo::ObjN` / `creationid` 分配器（tclOO.c:904
    /// `++fPtr->tsdPtr->nsCount`——同一解释器树的父/子 interp 共享同一
    /// `Rc<Cell<usize>>`，独立 `Interp::new()` 各自从 0 起步保单测确定性）。
    pub ns_counter: Rc<std::cell::Cell<usize>>,
    /// 零泄漏连续字符串驻留器（`perf_guard::StringArena`）：随 `Interp` Drop 整体回收，
    /// 无 `Box::leak`、无 `Rc<RefCell<...>>`、无每桶堆 `Vec`。
    pub interner: perf_guard::StringArena,
    /// 预驻留的 `"::"` 根命名空间 NameId（只读路径零查找）。
    pub root_ns_id: u32,
    /// 预驻留的空串 `""` NameId（builtin/plain 方法体零查找）。
    pub empty_id: u32,
    /// `private` 定义语境标志（TIP500）：`oo::define C {private ...}`
    /// 求值期间为真，语境内的 method/forward 定义强制不导出、variable
    /// 声明进 private 名单。`private` 无参返回它（oracle
    /// IsPrivateDefine 布尔）。
    pub define_private: bool,
    /// 打开 `oo::define`/`oo::objdefine` 时的调用方命名空间（`NameId`）：
    /// `definitionnamespace` 的 ns 参数以**调用方** ns 解析
    /// （GetNamespaceInOuterContext；`::oo::define` 语境自身的 ns 不对）。
    pub define_caller_ns: Option<u32>,
    /// Objects and classes whose destruction is in progress. Destruction
    /// cascades (a class onto its instances) and runs destructors before
    /// the tables let go, so a destructor naming its own class re-entered
    /// the same destruction once per instance until the recursion limit
    /// (`oo::class create C {destructor {C destroy}}`); a second request
    /// for a key in here does nothing.
    pub destroying: crate::interp::varmap::FxHashedSet<String>,
    /// Objects currently running their constructor (tclOO `Destructing`
    /// observation window): a destroy in this set records [`Self::stillborn`].
    pub constructing: crate::interp::varmap::FxHashedSet<String>,
    /// Destructor phase finished, namespace teardown in progress
    /// (tclOO `selfCls == NULL` window, Bug 7842f33a5c): a method call
    /// reaching this object while its namespace children are still being
    /// erased reports the method-lookup failure instead of dispatching.
    pub torn_down: crate::interp::varmap::FxHashedSet<String>,
    /// Objects deleted while their constructor ran; the create/new exit
    /// converts a normal constructor return into `TCL OO STILLBORN`.
    pub stillborn: crate::interp::varmap::FxHashedSet<String>,
    /// rtcl 扩展命令的清单隐藏集（::oo::define::property 等注册为
    /// 命令但 oracle `info commands ::oo::*` 无此名）。
    pub oo_hidden_ns_cmds: crate::interp::varmap::FxHashedSet<String>,
    // Unified entity table (objects AND classes — classes carry `class_part`).
    // Fx-hashed via NameId(u32); never iterated for output (`creation_order`
    // drives listings).
    pub objects: FxMapK<u32, OoObject>,
    /// Objects and classes in creation order (listing/cascade order) —
    /// `NameId`（u32）引用，不再每条目持 `Rc<str>`。
    pub creation_order: Vec<u32>,
    /// ::oo 子表本体（ARCH-TODO B1 止血，2026-12-05：原 = 事件史
    /// `Vec<(bool, String)>` 查询期重放——只 push 不压实，对象 churn
    /// 面每对象留 ~130 字节簿记线性增长；现 = Tcl 力学**增量维护**
    /// 的 owned 键表（`record_ns_insert`/`record_ns_delete` 直接在表
    /// 上操作：插入在席键保位（真实表 Tcl_FindHashEntry 同形）、删除
    /// 原位摘链 + 槽位回收——内存以峰值活键为界，重放与查询一体）。
    /// 序语义与事件史重放逐位一致（tclhash::TclTable 机制共享，oracle
    /// 钉形 dd1 destroy 快照/oo4 x2 兜底）。
    pub oo_ns_table: crate::interp::tclhash::TclTableOwned,
    pub active: Vec<ActiveMethod>,
    /// Alias commands created by TIP 478 `link`, keyed by owning object
    /// canonical name; removed when the object's `my` command disappears.
    pub linked_cmds: std::collections::HashMap<String, Vec<String>>,
    /// Pooled argument vectors for method invocation: taken at dispatch,
    /// returned after the call — steady-state method calls allocate
    /// nothing for the argument vector.
    pub args_pool: Vec<Vec<Value>>,
    pub define_stack: Vec<DefineTarget>,
    /// Per open definition script: targets deleted by a rename-to-empty
    /// inside their own script (parallel to `define_stack`).  Definition
    /// words then report tclsh's deletion error (oo-18.11).  Cleared with
    /// the script so a later same-named class is unaffected.
    pub define_deleted: Vec<crate::interp::varmap::FxHashedSet<String>>,
    /// D4（oo_del1 d7 钉形）：定义脚本体求值所在的**帧栈深**——定义
    /// 脚本不推新帧（rtcl 在定义目标帧内求值），info frame 的 proc 键
    /// 依此判「命令帧属于定义脚本体」（oracle 的 oo::define 语境帧 =
    /// FRAME_IS_OO_DEFINE 栈帧，非 proc 帧，永不产 proc 键；脚本内调
    /// 用的 proc 有独立帧，不受影响）。
    pub define_frame_depths: Vec<usize>,
    /// Multi-word `oo::define C <word> ...` / `oo::objdefine o <word> ...`
    /// prefix used in that form's arity messages; `None` inside a
    /// definition script, where tclsh names the bare word.
    pub define_cmd_prefix: Option<String>,
    /// `my`/`self`/`next` command keys → owning object key.  Entries whose
    /// key no longer holds such a command were renamed away and are swept
    /// when their owner is destroyed (oo-1.20).
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub my_commands: FxMapK<String, String>,
    /// Materialised/renamed `myclass` commands (same lifecycle as
    /// [`Self::my_commands`]).
    pub myclass_commands: FxMapK<String, String>,
    /// Native OO namespace commands whose dispatch derives the def word or
    /// info subcommand from the invoked key: `::oo::define::method` →
    /// "method", `::oo::define::variable` → slot "variable",
    /// `::oo::InfoClass::methods` → "methods", …  Populated at bootstrap
    /// and never mutated afterwards.
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub slot_words: FxMapK<String, String>,
    /// Structural mutation stamp: bumped at EVERY mutation of `oo.objects`
    /// structure (create, destroy, every define word — see `bump_mutation_stamp`).
    /// Every entry in [`OoState::caches`] validates against this single generation.
    pub mutation_ctr: u64,
    /// True iff at least one live class has a non-empty `filters` list.
    /// Sound across inheritance and mixins: when false and the receiver
    /// has no object-level filters, `invoke_method` skips `linearize`.
    pub has_any_class_filter: bool,
    /// FILTER_HANDLING 旗（tclOOCall.c TclOOInvokeContext 的 oPtr->flags
    /// FILTER_HANDLING 对应物，oo-12.4-6/14.7 机制映射）：filter 条目调
    /// 用置位；非 filter 条目调用 = 条目自身非 filter 且**链条无 filter
    /// 段**（filter 段在场 = next 贯穿过滤段——清位）时保持，否则清位。
    /// 置位期间新建的方法调用不进 filter（12.4 的 filter 体内 my Bar
    /// 不再拦——死循环面）；每次条目调用 save/restore（oracle 的
    /// SetFilterFlags/ResetFilterFlags 回调同构）。
    pub filter_handling: bool,
    /// True once any `my` command has been renamed away — gates
    /// `detach_object`'s renamed-my cleanup.
    pub has_renamed_my: bool,
    /// Object namespace → owner key for objects/classes whose command key
    /// differs from their namespace (named `create` objects, classes,
    /// delegate objects, renamed objects, `oo::copy` with custom ns, bootstrap
    /// objects).  Anonymous `[P new]` instances have `key == ns` and need NO
    /// entry here (zero bytes/instance).
    pub ns_to_owner: FxMapK<u32, u32>,
    /// Object namespaces whose virtual `my` command has been explicitly
    /// materialised/renamed/deleted (empty in normal programs) — keyed by `NameId`.
    pub my_detached: FxMapK<u32, ()>,
    /// Namespaces whose virtual `myclass` was materialised by `rename`.
    pub myclass_detached: FxMapK<u32, ()>,
    /// Unified OO dispatch, chain-resolution, constructor, and key-lookup caches.
    pub caches: OoCaches,
    /// TIP 558 configure 忙旗（tclOOProp.c TclOO_Configurable_Configure
    /// 的非 yieldable C 帧对应物）：configure 执行期间置位——getter/
    /// setter（经 `my <ReadProp…>` 调用）体内的 `yield`/`yieldto` 报
    /// `cannot yield: C stack busy`（ooProp-5.1-5.4 钉形）。
    pub prop_cfg_busy: bool,
}

impl OoState {
    /// 新实例（`interner` 为单份 `perf_guard::StringArena`，预驻留 `"::"`）。
    #[allow(dead_code)]
    pub(crate) fn new() -> Self {
        Self::new_with_counter(Rc::new(std::cell::Cell::new(0)))
    }

    /// 共享 `ns_counter` 的新实例（子解释器 `interp create` 继承父树计数器）。
    pub(crate) fn new_with_counter(ns_counter: Rc<std::cell::Cell<usize>>) -> Self {
        let mut interner = perf_guard::StringArena::new();
        let root_ns_id = interner.intern("::").as_u32();
        let empty_id = interner.intern("").as_u32();
        OoState {
            ns_counter,
            interner,
            root_ns_id,
            empty_id,
            ..Default::default()
        }
    }

    #[inline]
    pub(crate) fn alloc_obj_id(&self) -> usize {
        let next = self.ns_counter.get() + 1;
        self.ns_counter.set(next);
        next
    }

    #[inline]
    pub(crate) fn cur_obj_id(&self) -> usize {
        self.ns_counter.get()
    }

    /// 按名字查实体（只读）。
    #[inline]
    pub(crate) fn obj_get(&self, key: &str) -> Option<&OoObject> {
        let id = self.lookup_name(key)?;
        self.objects.get(&id)
    }

    /// 按名字查实体（可变）。
    #[inline]
    pub(crate) fn obj_get_mut(&mut self, key: &str) -> Option<&mut OoObject> {
        let id = self.lookup_name(key)?;
        self.objects.get_mut(&id)
    }

    /// ::oo 子表插入事件（尾串在事件时点捕获——销毁后对象离表）。
    /// 仅 `::oo::<单段>` 命名空间是 ::oo 的子表成员；自定义目标命名
    /// 空间（`oo::copy src dst ::custom::ns`）不是。在席尾去重：真实
    /// 表对在席 ns 的再插入是无操作（物质化路径二次 ensure 不入史）。
    pub(crate) fn record_ns_insert(&mut self, ns: &str) {
        if let Some(tail) = ns.strip_prefix("::oo::").filter(|t| !t.contains("::")) {
            // 在席键保位（真实表对在席 ns 的再插入是无操作）——
            // 原事件史的 oo_ns_live 去重由此取代。
            self.oo_ns_table.insert_find(tail, ());
        }
    }

    /// ::oo 子表删除事件（`detach_object` 的 keep_ns=false 路径、
    /// `namespace delete` 命名子路径）。
    pub(crate) fn record_ns_delete(&mut self, ns: &str) {
        if let Some(tail) = ns.strip_prefix("::oo::").filter(|t| !t.contains("::")) {
            // 原位摘链 + 槽位回收（真实表 Tcl_DeleteHashEntry 同形；
            // 其余键链序不变——dd1 destroy 快照钉形）。
            self.oo_ns_table.delete(tail);
        }
    }

    /// 按名字判实体存在。
    #[inline]
    pub(crate) fn obj_contains(&self, key: &str) -> bool {
        self.lookup_name(key)
            .is_some_and(|id| self.objects.contains_key(&id))
    }

    /// 按名字插入实体（自动驻留 key）。
    #[inline]
    pub(crate) fn obj_insert(&mut self, key: &str, v: OoObject) -> Option<OoObject> {
        let id = self.intern_name(key);
        self.objects.insert(id, v)
    }

    /// 按名字移除实体。
    #[inline]
    pub(crate) fn obj_remove(&mut self, key: &str) -> Option<OoObject> {
        let id = self.lookup_name(key)?;
        self.objects.remove(&id)
    }

    /// 若 `key` 是类实体，返回其 [`ClassPart`] 只读引用。
    #[inline]
    pub(crate) fn class_of(&self, key: &str) -> Option<&ClassPart> {
        self.obj_get(key).and_then(|o| o.as_class())
    }

    /// 若 `key` 是类实体，返回其 [`ClassPart`] 可变引用。
    #[inline]
    pub(crate) fn class_of_mut(&mut self, key: &str) -> Option<&mut ClassPart> {
        self.obj_get_mut(key).and_then(|o| o.as_class_mut())
    }

    /// `key` 是否是活跃类实体。
    #[inline]
    pub(crate) fn is_class(&self, key: &str) -> bool {
        self.obj_get(key).is_some_and(|o| o.is_class())
    }

    /// 驻留名（借用 `&self.interner`，随 `Interp` Drop 回收，零泄漏）。
    #[inline]
    pub(crate) fn name_of(&self, id: u32) -> &str {
        self.interner.get(to_sym_id(id))
    }

    /// 只读查驻留 id（不分配）。
    #[inline]
    pub(crate) fn lookup_name(&self, s: &str) -> Option<u32> {
        self.interner.lookup(s).map(perf_guard::SymId::as_u32)
    }

    /// 驻留一个名字（返回 1-based `NameId`；同名字等 id）。
    #[inline]
    pub(crate) fn intern_name(&mut self, s: &str) -> u32 {
        self.interner.intern(s).as_u32()
    }

    /// Owner key of a live OO object/class namespace (`::oo::ObjN` or
    /// custom `oo::copy` targetNamespace), or `None` if `ns` is not an
    /// active object namespace.  O(1) with zero extra memory for
    /// anonymous `[P new]` instances (where `key == ns`).
    #[inline]
    pub(crate) fn ns_owner(&self, ns: &str) -> Option<&str> {
        if let Some(id) = self.lookup_name(ns) {
            if let Some(o) = self.objects.get(&id) {
                if o.ns == id {
                    return Some(self.name_of(id));
                }
            }
            return self.ns_to_owner.get(&id).map(|&v| self.name_of(v));
        }
        None
    }

    /// True iff `ns` is currently a live OO object/class namespace.
    #[inline]
    pub(crate) fn is_object_ns(&self, ns: &str) -> bool {
        let Some(id) = self.lookup_name(ns) else {
            return false;
        };
        if let Some(o) = self.objects.get(&id) {
            if o.ns == id {
                return true;
            }
        }
        self.ns_to_owner.contains_key(&id)
    }

    /// True iff `ns` is the object namespace of a live class owning a real
    /// delegate child entity (`<ns>:: oo ::delegate`).
    #[inline]
    pub(crate) fn ns_has_delegate_child(&self, ns: &str) -> bool {
        self.ns_owner(ns)
            .and_then(|owner| self.class_of(owner))
            .is_some_and(|c| c.delegate.is_some())
    }

    /// True iff `ns` is the virtual parent namespace `<class_ns>:: oo `
    /// housing a live class's delegate command.
    #[inline]
    pub(crate) fn is_delegate_parent_ns(&self, ns: &str) -> bool {
        ns.strip_suffix(":: oo ")
            .is_some_and(|parent| self.ns_has_delegate_child(parent))
    }

    /// True iff `ns` has a live virtual `my` command (not yet detached by
    /// `rename`).
    #[inline]
    pub(crate) fn has_virtual_my(&self, ns: &str) -> bool {
        self.is_object_ns(ns)
            && self
                .lookup_name(ns)
                .map_or(true, |id| !self.my_detached.contains_key(&id))
    }

    /// If `qualified_cmd` is `<obj_ns>::my` for a live object whose `my`
    /// has not been detached, return its owner key.
    #[inline]
    pub(crate) fn resolve_virtual_my_owner(&self, qualified_cmd: &str) -> Option<&str> {
        let ns = qualified_cmd.strip_suffix("::my")?;
        if let Some(id) = self.lookup_name(ns) {
            if self.my_detached.contains_key(&id) {
                return None;
            }
        }
        self.ns_owner(ns)
    }

    /// If `qualified_cmd` is `<obj_ns>::myclass` for a live object, return
    /// its owner key.
    #[inline]
    pub(crate) fn resolve_virtual_myclass_owner(&self, qualified_cmd: &str) -> Option<&str> {
        let ns = qualified_cmd.strip_suffix("::myclass")?;
        if let Some(id) = self.lookup_name(ns) {
            if self.myclass_detached.contains_key(&id) {
                return None;
            }
        }
        self.ns_owner(ns)
    }
}

/// Dispatcher function pointer for virtual `::oo::ObjN::my` resolution
/// in `eval.rs`.
#[inline]
pub(crate) fn cmd_oo_my_fn() -> crate::command::CommandFunc {
    cmd_oo_my
}

/// Dispatcher function pointer for virtual `::oo::ObjN::myclass` resolution
/// in `eval.rs`.
#[inline]
pub(crate) fn cmd_oo_myclass_fn() -> crate::command::CommandFunc {
    cmd_oo_myclass
}

/// Materialise a virtual `::oo::ObjN::my` into `interp.commands` and
/// `interp.oo.my_commands` right before `rename` resolves `old_name`.
pub(crate) fn materialize_virtual_my(interp: &mut Interp, old_name: &str) {
    let cand = if old_name.starts_with("::") {
        normalise(old_name)
    } else if old_name.contains("::") {
        let q = qualify(
            &interp.syms.borrow().get(interp.current_namespace),
            old_name,
        );
        if interp.oo.resolve_virtual_my_owner(&q).is_some() {
            q
        } else {
            format!("::{}", old_name)
        }
    } else if old_name == "my" {
        qualify(&interp.syms.borrow().get(interp.current_namespace), "my")
    } else {
        return;
    };
    let Some(owner) = interp
        .oo
        .resolve_virtual_my_owner(&cand)
        .map(str::to_string)
    else {
        return;
    };
    let Some(ns) = cand.strip_suffix("::my") else {
        return;
    };
    if interp.cmd.builtin_contains(&cand) || interp.cmd.proc_contains(&cand) {
        return;
    }
    let ns_id = interp.oo.intern_name(ns);
    interp.oo.my_detached.insert(ns_id, ());
    interp.cmd.builtin_insert(cand.clone(), cmd_oo_my);
    interp.oo.my_commands.insert(cand, owner);
    interp.oo.has_renamed_my = true;
}

/// Materialise a virtual `::oo::ObjN::myclass` before `rename` resolves it.
pub(crate) fn materialize_virtual_myclass(interp: &mut Interp, old_name: &str) {
    let cand = if old_name.starts_with("::") {
        normalise(old_name)
    } else if old_name.contains("::") {
        let q = qualify(
            &interp.syms.borrow().get(interp.current_namespace),
            old_name,
        );
        if interp.oo.resolve_virtual_myclass_owner(&q).is_some() {
            q
        } else {
            format!("::{}", old_name)
        }
    } else if old_name == "myclass" {
        qualify(
            &interp.syms.borrow().get(interp.current_namespace),
            "myclass",
        )
    } else {
        return;
    };
    let Some(owner) = interp
        .oo
        .resolve_virtual_myclass_owner(&cand)
        .map(str::to_string)
    else {
        return;
    };
    let Some(ns) = cand.strip_suffix("::myclass") else {
        return;
    };
    if interp.cmd.builtin_contains(&cand) || interp.cmd.proc_contains(&cand) {
        return;
    }
    let ns_id = interp.oo.intern_name(ns);
    interp.oo.myclass_detached.insert(ns_id, ());
    interp.cmd.builtin_insert(cand.clone(), cmd_oo_myclass);
    interp.oo.myclass_commands.insert(cand, owner);
    interp.oo.has_renamed_my = true;
}
