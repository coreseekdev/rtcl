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
}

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
    pub(super) vars: Option<Rc<Vec<String>>>,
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
    pub(super) var_specs: Rc<Vec<crate::interp::MethodVarSpec>>,
    /// Hot-cache of per-instance resolved prelink lists (bounded, 2-hit
    /// promoted via `last_miss_ns`): a single-pass sweep over N objects
    /// uses `Direct` with zero cache allocations, while any hot repeated
    /// instance promotes into `hot_links` on its second call.
    pub(super) hot_links: std::collections::VecDeque<(u32, Rc<Vec<crate::interp::PrelinkEntry>>)>,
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
    pub kind: MethodKind,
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
            interp.oo.name_of(a.obj), method
        )),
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

/// One resolvable link in a method chain.
#[derive(Debug, Clone)]
pub(crate) struct ChainEntry {
    pub owner: Owner,
    pub def: MethodDef,
    /// The owner's `variable` list (identity) as of chain construction,
    /// captured while the table entry was already at hand.  Sound to reuse
    /// while `mutation_ctr` is unchanged: the field's only writer
    /// (`oo::define variable`) swaps the Rc and bumps the counter, and
    /// chains handed out are stamped by it.  `None` (chains not from the
    /// stamp-checked memo) falls back to the per-call probe.
    pub vars: Option<Rc<Vec<String>>>,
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

/// Flat resolution-chain cache key `(target NameId, method NameId, ChainKind)`:
/// unifies the 5 former memos (`chain_memo*`, `class_chain_memo*`, `ctor_memo`)
/// into a single FxHash probe with zero per-object inner HashMap allocations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct ChainCacheKey {
    pub target: u32,
    pub method: u32,
    pub kind: ChainKind,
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
    /// 对象侧的同款提及名单（见 OoClass.mentioned）。
    pub mentioned: Vec<String>,
    /// `variable` declarations (definition order).  `Rc`: the method-call
    /// fast path memoises on this list's identity (a declaration replaces
    /// the whole vector, so a pointer compare detects it).
    pub variables: Option<Rc<Vec<String>>>,
    /// TIP500 `private variable` 声明（见 [`OoClass.private_variables`]）。
    pub private_variables: Vec<String>,
    /// 9.1 `oo::configurable` 的属性定义（实例级）。
    pub properties: Vec<PropertyDef>,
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
        Self { ns, class, epoch, extra: None, class_part: None }
    }

    #[inline]
    pub(crate) fn new_class(ns: u32, epoch: usize, class: u32, part: ClassPart) -> Self {
        Self { ns, class, epoch, extra: None, class_part: Some(Box::new(part)) }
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

    #[inline]
    // perf-lint:expect(PERF009, reason = "returns Rc identity for O(1) pointer-eq memo lookup")
    pub(crate) fn variables_opt(&self) -> Option<&Rc<Vec<String>>> {
        self.extra.as_deref().and_then(|e| e.variables.as_ref())
    }

    #[inline]
    pub(crate) fn private_variables(&self) -> &[String] {
        self.extra
            .as_deref()
            .map_or(&[], |e| e.private_variables.as_slice())
    }

    #[inline]
    pub(crate) fn properties(&self) -> &[PropertyDef] {
        self.extra.as_deref().map_or(&[], |e| e.properties.as_slice())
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

/// 名字驻留器（interpreter-lifetime arena）：每个不同标识符只在 `names`
/// 里存一份 `&'static str`，对外是 4 字节的 [`NameId`]（= arena 下标，
/// 等价于 offset；长度由 `&str` 自带）。相等=整数相等，**无引用计数、
/// 无逐串分配**（与 `Rc<str>` 的语义区别正在于此——缓冲所有权归 arena
/// 一份，视图只记下标）。名字从进程生命周期常驻（arena 语义）。
#[derive(Debug, Default)]
pub(crate) struct NameInterner {
    names: Vec<&'static str>,
    /// 字节哈希 → 候选下标（同哈希用字节比较消歧）。
    index: crate::interp::varmap::FxHashedMap<u64, Vec<u32>>,
}

impl NameInterner {
    fn hash(s: &str) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        s.hash(&mut h);
        h.finish()
    }

    pub(crate) fn intern(&mut self, s: &str) -> u32 {
        let h = Self::hash(s);
        if let Some(v) = self.index.get(&h) {
            for &id in v {
                if self.names[id as usize] == s {
                    return id;
                }
            }
        }
        let id = self.names.len() as u32;
        let leaked: &'static str = Box::leak(s.to_owned().into_boxed_str());
        self.names.push(leaked);
        self.index.entry(h).or_default().push(id);
        id
    }

    #[inline]
    pub(crate) fn name(&self, id: u32) -> &'static str {
        self.names[id as usize]
    }

    pub(crate) fn lookup(&self, s: &str) -> Option<u32> {
        let h = Self::hash(s);
        self.index
            .get(&h)?
            .iter()
            .copied()
            .find(|&id| self.names[id as usize] == s)
    }
}

/// 可驻留的键输入（调用点可继续传 `&str`/`String`，无需改写）。
pub(crate) trait InternKey {
    fn intern_str(&self) -> &str;
}
impl InternKey for str {
    fn intern_str(&self) -> &str {
        self
    }
}
impl InternKey for &str {
    fn intern_str(&self) -> &str {
        self
    }
}
impl InternKey for String {
    fn intern_str(&self) -> &str {
        self.as_str()
    }
}

/// 以 `NameId`(u32) 为内部键、对外呈 `&str` 键的映射（`HashMap` 同形子集）。
/// 调用点基本不改写；每条目不再持一份 `Rc<str>`，键是驻留 id。
#[derive(Debug)]
pub(crate) struct NameMap<V> {
    map: crate::interp::varmap::FxHashedMap<u32, V>,
    intern: Rc<RefCell<NameInterner>>,
}

impl<V> NameMap<V> {
    pub(crate) fn with(intern: Rc<RefCell<NameInterner>>) -> Self {
        Self { map: Default::default(), intern }
    }
    #[inline]
    pub(crate) fn get(&self, key: &str) -> Option<&V> {
        let id = self.intern.borrow().lookup(key)?;
        self.map.get(&id)
    }
    #[inline]
    pub(crate) fn get_mut(&mut self, key: &str) -> Option<&mut V> {
        let id = self.intern.borrow().lookup(key)?;
        self.map.get_mut(&id)
    }
    #[inline]
    pub(crate) fn contains_key(&self, key: &str) -> bool {
        self.intern.borrow().lookup(key).map_or(false, |id| self.map.contains_key(&id))
    }
    pub(crate) fn remove(&mut self, key: &str) -> Option<V> {
        let id = self.intern.borrow().lookup(key)?;
        self.map.remove(&id)
    }
    pub(crate) fn insert(&mut self, key: impl InternKey, v: V) -> Option<V> {
        let id = self.intern.borrow_mut().intern(key.intern_str());
        self.map.insert(id, v)
    }
    /// 键（驻留名 `&'static str`）+ 值。
    pub(crate) fn get_key_value(&self, key: &str) -> Option<(&'static str, &V)> {
        let id = self.intern.borrow().lookup(key)?;
        let name = self.intern.borrow().name(id);
        self.map.get(&id).map(|v| (name, v))
    }
    pub(crate) fn values(&self) -> impl Iterator<Item = &V> {
        self.map.values()
    }
    pub(crate) fn values_mut(&mut self) -> impl Iterator<Item = &mut V> {
        self.map.values_mut()
    }
}

impl<V> Default for NameMap<V> {
    fn default() -> Self {
        Self { map: Default::default(), intern: Rc::new(RefCell::new(NameInterner::default())) }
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
    pub variables: Rc<Vec<String>>,
    /// Names hidden by `unexport` of a method this class does not itself
    /// define (hides the inherited implementation).
    pub hidden: Vec<String>,
    /// Names **mentioned** by `export`/`unexport` for which no own method
    /// exists (tclsh 的 exportedMes/hiddenMes 记账)：`deletemethod`/
    /// `renamemethod` 遇到名单上的名字静默消费（oo7 d15/u2/n2），不在
    /// 名单上才报 `method X does not exist`（u5/u6/n3）。
    pub mentioned: Vec<String>,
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
    /// 9.1 configurable 属性（类级）。
    pub properties: Vec<PropertyDef>,
    /// TIP524 定义命名空间（`definitionnamespace ?kind? ns` 设置）：
    /// `None` = 未设置（info class definitionnamespace → {}）。锁定值
    /// （oo::object 的 instance / oo::class 的 class）与用户设置同形。
    pub defns_class: Option<String>,
    pub defns_instance: Option<String>,
}

/// 9.1 configurable property kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropKind {
    Readable,
    Writable,
    ReadWrite,
}

#[derive(Debug, Clone)]
pub struct PropertyDef {
    pub name: String,
    pub kind: PropKind,
    pub getter: Option<u32>,
    pub setter: Option<u32>,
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
    pub chain: Rc<Vec<ChainEntry>>,
    pub index: usize,
    /// `frames.len()` before the method's frame was pushed; the entry is
    /// live while `frames.len() > frame_depth`.
    pub frame_depth: usize,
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
    pub chain: Rc<Vec<ChainEntry>>,
}

/// Bounded unified OO resolution/dispatch caches under a single mutation
/// generation (`OoState::mutation_ctr`).
pub(super) const CHAINS_CACHE_MAX: usize = 4096;
pub(super) const KEYS_CACHE_MAX: usize = 2048;

#[derive(Debug, Default)]
pub(crate) struct OoCaches {
    /// Unified resolution-chain memo: `(target, method, ChainKind) -> (gen, chain)`.
    pub chains: FxMapK<ChainCacheKey, (u64, Rc<Vec<ChainEntry>>)>,
    /// Number of `ObjPublic`/`ObjPrivate` entries currently in `chains`
    /// (lets `on_detach` skip scanning `chains` for plain instances).
    pub obj_chain_count: usize,
    /// Shared empty chain reused for unknown-method probes and no-ctor classes.
    pub empty_chain: Rc<Vec<ChainEntry>>,
    /// The object dispatcher's cache entry — single slot.
    pub obj_slot: Option<OoCallCache>,
    /// The `my` dispatcher's two-entry set (`my a` / `my b` recursion).
    pub my_slots: [Option<OoCallCache>; 2],
    /// Alternating fill cursor for [`Self::my_slots`].
    pub my_slot_next: u8,
    /// Flat `(ns_id, typed_id) -> (gen, canonical &'static str)` memo.
    /// `RefCell` so `&Interp` read paths (`resolve_object_key`) can populate it.
    pub keys: RefCell<FxMapK<(u32, u32), (u64, &'static str)>>,
    /// True iff `keys` may contain an entry resolved in `::oo` (lets `[P new]`
    /// skip scanning `keys` in the common case).
    pub has_oo_ns_key: core::cell::Cell<bool>,
}

impl OoCaches {
    #[inline]
    pub(crate) fn get_chain(&self, key: ChainCacheKey, gen: u64) -> Option<Rc<Vec<ChainEntry>>> {
        self.chains
            .get(&key)
            .filter(|(s, _)| *s == gen)
            .map(|(_, c)| Rc::clone(c))
    }

    pub(crate) fn put_chain(&mut self, key: ChainCacheKey, gen: u64, chain: Rc<Vec<ChainEntry>>) {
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
    pub next_obj_id: usize,
    /// 标识符驻留器（名字只存一份，视图=NameId；无 Rc<str>、无计数）。
    /// `objects`/`classes`/`creation_order` 共用这一份 interner。
    pub interner: Rc<RefCell<NameInterner>>,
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
    // Unified entity table (objects AND classes — classes carry `class_part`).
    // Fx-hashed via NameId(u32); never iterated for output (`creation_order`
    // drives listings).
    pub objects: NameMap<OoObject>,
    /// Objects and classes in creation order (listing/cascade order) —
    /// `NameId`（u32）引用，不再每条目持 `Rc<str>`。
    pub creation_order: Vec<u32>,
    pub active: Vec<ActiveMethod>,
    /// Pooled argument vectors for method invocation: taken at dispatch,
    /// returned after the call — steady-state method calls allocate
    /// nothing for the argument vector.
    pub args_pool: Vec<Vec<Value>>,
    pub define_stack: Vec<DefineTarget>,
    /// Multi-word `oo::define C <word> ...` / `oo::objdefine o <word> ...`
    /// prefix used in that form's arity messages; `None` inside a
    /// definition script, where tclsh names the bare word.
    pub define_cmd_prefix: Option<String>,
    /// `my`/`self`/`next` command keys → owning object key.  Entries whose
    /// key no longer holds such a command were renamed away and are swept
    /// when their owner is destroyed (oo-1.20).
    pub my_commands: FxMapK<String, String>,
    /// Native OO namespace commands whose dispatch derives the def word or
    /// info subcommand from the invoked key: `::oo::define::method` →
    /// "method", `::oo::define::variable` → slot "variable",
    /// `::oo::InfoClass::methods` → "methods", …  Populated at bootstrap
    /// and never mutated afterwards.
    pub slot_words: FxMapK<String, String>,
    /// Structural mutation stamp: bumped at EVERY mutation of `oo.objects`
    /// structure (create, destroy, every define word — see `bump_mutation_stamp`).
    /// Every entry in [`OoState::caches`] validates against this single generation.
    pub mutation_ctr: u64,
    /// True iff at least one live class has a non-empty `filters` list.
    /// Sound across inheritance and mixins: when false and the receiver
    /// has no object-level filters, `invoke_method` skips `linearize`.
    pub has_any_class_filter: bool,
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
    /// Unified OO dispatch, chain-resolution, constructor, and key-lookup caches.
    pub caches: OoCaches,
}

impl OoState {
    /// 新实例（`interner` 为 `objects` 与 `creation_order` 等身份账本共用）。
    pub(crate) fn new() -> Self {
        let interner = Rc::new(RefCell::new(NameInterner::default()));
        OoState {
            interner: Rc::clone(&interner),
            objects: NameMap::with(interner),
            ..Default::default()
        }
    }

    /// 若 `key` 是类实体，返回其 [`ClassPart`] 只读引用。
    #[inline]
    pub(crate) fn class_of(&self, key: &str) -> Option<&ClassPart> {
        self.objects.get(key).and_then(|o| o.as_class())
    }

    /// 若 `key` 是类实体，返回其 [`ClassPart`] 可变引用。
    #[inline]
    pub(crate) fn class_of_mut(&mut self, key: &str) -> Option<&mut ClassPart> {
        self.objects.get_mut(key).and_then(|o| o.as_class_mut())
    }

    /// `key` 是否是活跃类实体。
    #[inline]
    pub(crate) fn is_class(&self, key: &str) -> bool {
        self.objects.get(key).is_some_and(|o| o.is_class())
    }

    /// 驻留名（`&'static str`，arena 常驻）。
    #[inline]
    pub(crate) fn name_of(&self, id: u32) -> &'static str {
        self.interner.borrow().name(id)
    }

    /// 驻留一个名字（返回 `NameId`；同名字等 id）。
    #[inline]
    pub(crate) fn intern_name(&self, s: &str) -> u32 {
        self.interner.borrow_mut().intern(s)
    }

    /// Owner key of a live OO object/class namespace (`::oo::ObjN` or
    /// custom `oo::copy` targetNamespace), or `None` if `ns` is not an
    /// active object namespace.  O(1) with zero extra memory for
    /// anonymous `[P new]` instances (where `key == ns`).
    #[inline]
    pub(crate) fn ns_owner(&self, ns: &str) -> Option<&'static str> {
        if let Some((k, o)) = self.objects.get_key_value(ns) {
            if self.name_of(o.ns) == ns {
                return Some(k);
            }
        }
        if let Some(id) = self.interner.borrow().lookup(ns) {
            return self.ns_to_owner.get(&id).map(|&v| self.name_of(v));
        }
        None
    }

    /// True iff `ns` is currently a live OO object/class namespace.
    #[inline]
    pub(crate) fn is_object_ns(&self, ns: &str) -> bool {
        if let Some(o) = self.objects.get(ns) {
            if self.name_of(o.ns) == ns {
                return true;
            }
        }
        self.interner.borrow().lookup(ns).map_or(false, |id| self.ns_to_owner.contains_key(&id))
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
                .interner
                .borrow()
                .lookup(ns)
                .map_or(true, |id| !self.my_detached.contains_key(&id))
    }

    /// If `qualified_cmd` is `<obj_ns>::my` for a live object whose `my`
    /// has not been detached, return its owner key.
    #[inline]
    pub(crate) fn resolve_virtual_my_owner(&self, qualified_cmd: &str) -> Option<&'static str> {
        let ns = qualified_cmd.strip_suffix("::my")?;
        if let Some(id) = self.interner.borrow().lookup(ns) {
            if self.my_detached.contains_key(&id) {
                return None;
            }
        }
        self.ns_owner(ns)
    }

    /// If `qualified_cmd` is `<obj_ns>::myclass` for a live object, return
    /// its owner key.
    #[inline]
    pub(crate) fn resolve_virtual_myclass_owner(&self, qualified_cmd: &str) -> Option<&'static str> {
        let ns = qualified_cmd.strip_suffix("::myclass")?;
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
        let q = qualify(&interp.current_namespace, old_name);
        if interp.oo.resolve_virtual_my_owner(&q).is_some() {
            q
        } else {
            format!("::{}", old_name)
        }
    } else if old_name == "my" {
        qualify(&interp.current_namespace, "my")
    } else {
        return;
    };
    let Some(owner) = interp.oo.resolve_virtual_my_owner(&cand) else {
        return;
    };
    let Some(ns) = cand.strip_suffix("::my") else {
        return;
    };
    if interp.commands.contains_key(&cand) || interp.procs.contains_key(&cand) {
        return;
    }
    let ns_id = interp.oo.intern_name(ns);
    interp.oo.my_detached.insert(ns_id, ());
    interp.commands.insert(cand.clone(), cmd_oo_my);
    interp.oo.my_commands.insert(cand, owner.to_string());
    interp.oo.has_renamed_my = true;
}

