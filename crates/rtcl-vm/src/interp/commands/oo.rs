//! TclOO — the object system (`oo::object`, `oo::class`, `oo::define`,
//! `oo::objdefine`, `oo::copy`, `info object`, `info class`).
//!
//! Semantics pinned against tclsh 8.6.17 (see `judge/probes/oo_probe*.tcl`):
//!
//! * Objects are commands backed by a per-object namespace `::oo::ObjN`
//!   (auto-generated for BOTH `create` and `new` — `oo::object create
//!   ::one::two::three` still gets `::oo::ObjN` as its namespace).
//! * Method resolution order: the object's own methods, then the object's
//!   mixins (C3), then the class chain (C3) with each chain class's mixins
//!   ahead of the class itself.  A class-level mixin beats a superclass.
//! * Only methods whose name starts with a lowercase letter are exported;
//!   `unknown method "x": must be ...` lists the *exported* chain methods
//!   plus `destroy` (sorted, `a, b or c`), with `new` suppressed on
//!   `::oo::class` itself.
//! * Method bodies run through the ordinary proc machinery with a synthetic
//!   first parameter carrying the method name, so `wrong # args: should be
//!   "inst1 m a b"` and `info level 0` = `inst1 m x` both come out right;
//!   the frame namespace is the object's namespace.
//! * `variable` declarations link by *defining* owner only (an inherited
//!   class's variables are not visible in a subclass method).
//! * Definition scripts (`oo::define C { ... }`) evaluate in the
//!   `::oo::define` namespace; errors gain an
//!   `(in definition script for class "::C" line N)` frame.  The multi-word
//!   form (`oo::define C method nm {a} {b}`) dispatches the definition word
//!   directly and adds no such frame.
//! * Destroying a class destroys every object whose chain contains it plus
//!   every class (subclass or class-mixin user) whose chain contains it.

use crate::error::{Error, ErrorCode, Result};
use crate::interp::commands::misc;
use crate::interp::commands::namespace::{normalise, parent_of, qualify};
use crate::interp::{Interp, ProcDef, Rc};
use crate::value::Value;
use core::cell::RefCell;

#[cfg(not(feature = "embedded"))]
use std::collections::HashMap;
type FxMapK<K, V> =
    std::collections::HashMap<K, V, std::hash::BuildHasherDefault<crate::interp::varmap::VarHasher>>;
#[cfg(feature = "embedded")]
type FxMapK<K, V> = alloc::collections::BTreeMap<K, V>;

#[cfg(feature = "embedded")]
use alloc::collections::BTreeMap as HashMap;

#[cfg(not(feature = "embedded"))]
use std::collections::HashSet;

#[cfg(feature = "embedded")]
use alloc::collections::BTreeSet as HashSet;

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
    vars: Option<Rc<Vec<String>>>,
    method: u32,
    /// Assembled+compiled ProcDef — instance-namespace independent,
    /// shared by every instance of the owner (never written back: OO
    /// statics are always empty, so `call_proc`'s `Rc::make_mut`
    /// write-back cannot fire; a stale-epoch unit recompiles at the
    /// call gate, same as a named proc's).
    def: Rc<ProcDef>,
    /// Method-level `variable` specs (shared, instance-independent):
    /// declared names minus parameter-bound names + the frame slot each
    /// occupies in the compiled body.  Per-instance resolution
    /// (`::oo::ObjN::v` string math) happens at frame install on a stack
    /// buffer — no per-instance map is kept resident.
    var_specs: Rc<Vec<crate::interp::MethodVarSpec>>,
    /// Hot-cache of per-instance resolved prelink lists (bounded, 2-hit
    /// promoted via `last_miss_ns`): a single-pass sweep over N objects
    /// uses `Direct` with zero cache allocations, while any hot repeated
    /// instance promotes into `hot_links` on its second call.
    hot_links: Vec<(u32, Rc<Vec<crate::interp::PrelinkEntry>>)>,
    last_miss_ns: Option<u32>,
}

/// Hot-links entries kept per [`ProcMemoEntry`].
const PROC_HOT_LINKS_MAX: usize = 8;

/// Capped evict-oldest on the (method, vars-identity) key: a
/// `renamemethod` alternating two names (and a `variable`
/// redeclaration) each keep their own build instead of ping-ponging a
/// single slot.  Alternating *instances* no longer need separate
/// entries — the def is shared and only the per-ns links rotate.
type ProcMemo = Vec<ProcMemoEntry>;
const PROC_MEMO_MAX: usize = 4;

/// The [`MethodDef::head_cache`] cell: (typed name's `Value`, method
/// `NameId`, the two head Values [typed, method]).
type HeadCache = (Value, u32, Value, Value);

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
fn fresh_memo() -> Rc<RefCell<ProcMemo>> {
    Rc::new(RefCell::new(Vec::new()))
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

/// 链解析 memo：类/对象 NameId → (方法 NameId → (stamp, 条目))。
type ChainMemo = FxMapK<u32, (u64, Rc<Vec<ChainEntry>>)>;

/// 对象/类键解析 memo：ns NameId → (typed NameId → (stamp, 驻留规范名))。
type KeyMemo = FxMapK<u32, (u64, Option<&'static str>)>;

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

/// A plain object (48B inline; per-object override tables live in
/// [`OoObjectExtra`] on demand).
#[derive(Debug, Clone)]
pub(crate) struct OoObject {
    /// Per-object namespace（`::oo::ObjN`）的 `NameId`（驻留 arena 下标）。
    /// 名以 `NameInterner` 单份存，实体只持 u32——无 `Rc<str>`、无计数。
    pub ns: u32,
    /// Canonical class key 的 `NameId`（驻留 id；不再每实例持一份 `Rc<str>`）。
    pub class: u32,
    /// Creation epoch（tclsh 的 `oPtr->creationEpoch`，TIP500）：与 ObjN
    /// 命名共用一个计数器（tclOO.c AllocateObject：指定 ns 形也是
    /// `++nsCount`）——`info object creationid` 的值。0 仅是占位，一切
    /// 创建路径必须显式赋值。
    pub epoch: usize,
    /// Per-object overrides (`oo::objdefine`), `None` for plain instances.
    pub extra: Option<Box<OoObjectExtra>>,
}

impl OoObject {
    #[inline]
    pub(crate) fn new(ns: u32, epoch: usize, class: u32) -> Self {
        Self { ns, class, epoch, extra: None }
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
    pub(crate) fn variables_opt(&self) -> Option<&Rc<Vec<String>>> {
        self.extra.as_deref().and_then(|e| e.variables.as_ref())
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
    index: std::collections::HashMap<u64, Vec<u32>>,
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

/// A class (both the behaviour of its instances and, via `obj_*`, the
/// class-as-object's own per-object definitions).
#[derive(Debug, Default, Clone)]
pub(crate) struct OoClass {
    pub ns: u32,
    /// 隐式 delegate 的 ObjN 数值身份（Tcl 9.1 每个用户类建一个 delegate
    /// 对象，其命名空间占一个 ObjN）。rtcl 不建 delegate 对象、也不存
    /// `Rc<str>` 名——只记 u32 身份（零引用计数），需要名字时按
    /// `::oo::Obj{id}` 派生。
    pub delegate_id: Option<u32>,
    /// Creation epoch — see [`OoObject.epoch`].
    pub epoch: usize,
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
    /// `filter` names (stored; not executed).
    pub filters: Vec<String>,
    // ── the class object's own per-object definitions (oo::objdefine) ──
    pub obj_methods: Vec<(String, MethodDef)>,
    pub obj_variables: Rc<Vec<String>>,
    pub obj_mixins: Vec<String>,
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
    pub destroying: std::collections::HashSet<String>,
    // Fx-hashed: these are probed by canonical object/class key on every
    // OO dispatch (`resolve_object_key`, `owner_variables`,
    // `object_ns_of`); std's SipHash was ~5% of the oo_bench2_vars
    // profile in `find<(String, OoClass)>`.  Never iterated for output
    // (`creation_order` drives listings), so the hash choice is
    // order-invisible.
    pub objects: NameMap<OoObject>,
    pub classes: NameMap<OoClass>,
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
    /// Structural mutation stamp: bumped at EVERY mutation of the class /
    /// object tables (create, destroy, every define word — see the bump
    /// sites in this module).  [`OoState::chain_memo`] entries validate
    /// against it, the same pattern as `Interp::cmd_generation` ageing the
    /// resolution cache.  Every write to `oo.classes`/`oo.objects`
    /// structure lives in this file; a missed bump site would serve a
    /// stale chain, so the grep audit is `classes.(insert|remove|get_mut)`
    /// + `objects.(insert|remove|get_mut)`.
    pub mutation_ctr: u64,
    /// Resolution-chain memo (tclsh caches the call context the same way):
    /// object/class key → method → the chain as built, valid under the
    /// `mutation_ctr` stamp it was built at (nested maps so a hit probes
    /// by `&str` twice and allocates nothing — the flat
    /// `(String, String)` key allocated two Strings per probe, visible in
    /// the OO call profile).  `chain_memo` serves plain dispatch,
    /// `chain_memo_priv` the `include_private` (`my`) one.  A mutation
    /// anywhere retires every entry at once — conservative but exactly
    /// tclsh's re-resolution semantics.  Bounded with clear-on-overflow
    /// (wasm32 is a target).  The `Rc` chain is shared with the
    /// `ActiveMethod` snapshots, so `next` also stops paying a
    /// `to_vec` per invocation.
    pub chain_memo: FxMapK<u32, ChainMemo>,
    /// The `include_private` half of [`Self::chain_memo`].
    pub chain_memo_priv: FxMapK<u32, ChainMemo>,
    /// Shared instance-chain memo keyed by **class NameId** for plain
    /// instances (`obj.is_plain_dispatch()`, i.e. no per-object methods,
    /// mixins, or hidden list).  All instances of a class share one
    /// entry — eliminating per-instance `ChainMemo` HashMaps and
    /// `linearize` calls across N live instances.
    pub class_chain_memo: FxMapK<u32, ChainMemo>,
    /// The `include_private` half of [`Self::class_chain_memo`].
    pub class_chain_memo_priv: FxMapK<u32, ChainMemo>,
    /// 类构造器链 memo：类 NameId → (stamp, 有构造器的链序类名单)。构造器
    /// 存在性随 `mutation_ctr` 失效（set_method / define word 同点清
    /// ——见 `invalidate_class_shape_memo`）。None = 无构造器（常见
    /// 形状：`P new` 零 linearize/ctor_chain 重建）。
    pub ctor_memo: FxMapK<u32, (u64, Option<Rc<Vec<ChainEntry>>>)>,
    /// True iff at least one live class has a non-empty `filters` list.
    /// Sound across inheritance and mixins: when false and the receiver
    /// has no object-level filters, `invoke_method` skips `linearize`.
    pub has_any_class_filter: bool,
    /// True once any `my` command has been renamed away — gates
    /// `detach_object`'s renamed-my cleanup.
    pub has_renamed_my: bool,
    /// Object namespace → owner key for objects/classes whose command key
    /// differs from their namespace (named `create` objects, classes,
    /// renamed objects, `oo::copy` with custom ns, bootstrap objects).
    /// Anonymous `[P new]` instances have `key == ns` and need NO entry
    /// here (zero bytes/instance).
    pub ns_to_owner: FxMapK<u32, u32>,
    /// 隐式 delegate 命名空间的**数值身份**集合（`ObjN` 的 N）。用 u32
    /// 而非字符串：无 `Rc<str>`/无引用计数，`namespace exists` 由
    /// `::oo::ObjN` 解析出 N 后做整数集合查。与 `ns_to_owner` 分开——
    /// delegate 不是可派发对象 ns，不影响 `my` 解析/对象归属。
    pub delegate_nss: std::collections::HashSet<u32>,
    /// Object namespaces whose virtual `my` command has been explicitly
    /// materialised/renamed/deleted (empty in normal programs) — keyed by `NameId`.
    pub my_detached: FxMapK<u32, ()>,
    /// The object dispatcher's cache entry — a single slot: its hot loops
    /// repeat one method, and a second probe costs a few instructions per
    /// call (measured).  See [`OoCallCache`].
    pub obj_cache: Option<OoCallCache>,
    /// The `my` dispatcher's two-entry set: method bodies alternate
    /// `my a` / `my b` recursion, which a single slot thrashed (Round AB).
    pub my_cache: [Option<OoCallCache>; 2],
    /// Alternating fill cursor for [`Self::my_cache`].
    pub my_cache_next: u8,
    /// Typed-name → canonical object/class key memo (see
    /// `resolve_object_key`): current namespace NameId → typed NameId →
    /// (stamp, resolution).  `RefCell` so `&Interp` read paths can fill
    /// it, the `proc_memo` precedent.
    pub key_memo: RefCell<FxMapK<u32, KeyMemo>>,
}

impl OoState {
    /// 新实例（`interner` 为 creation_order 等身份账本共用；objects/
    /// classes 仍自带 `Rc<str>` 键，下一批再并入本 interner）。
    pub(crate) fn new() -> Self {
        let interner = Rc::new(RefCell::new(NameInterner::default()));
        OoState {
            interner: Rc::clone(&interner),
            objects: NameMap::with(Rc::clone(&interner)),
            classes: NameMap::with(interner),
            ..Default::default()
        }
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
}

/// Dispatcher function pointer for virtual `::oo::ObjN::my` resolution
/// in `eval.rs`.
#[inline]
pub(crate) fn cmd_oo_my_fn() -> crate::command::CommandFunc {
    cmd_oo_my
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

// ── init ───────────────────────────────────────────────────────────────

fn builtin_method(interp: &Interp, name: &'static str) -> MethodDef {
    MethodDef {
        params: Vec::new().into(),
        body: interp.oo.intern_name(""),
        exported: true,
        kind: MethodKind::Builtin(name),
        proc_memo: fresh_memo(),
        head_cache: RefCell::new(None),
    }
}

/// The object dispatcher's canonical keys: object commands live in
/// `oo.objects`/`oo.classes` — one O(1) probe answers for every
/// instance without per-instance metadata bookkeeping.
pub(crate) fn is_object_command_key(interp: &Interp, key: &str) -> bool {
    interp.oo.objects.contains_key(key) || interp.oo.classes.contains_key(key)
}

fn register_object_command(interp: &mut Interp, key: &str, func: crate::command::CommandFunc) {
    if interp.commands.insert(key.to_string(), func).is_none() {
        interp.note_new_command(key);
    }
    // 内存批（task/oomem）：per-instance 的 command_categories/
    // command_meta 条目不再写（每实例 3 个表 × ~100B 是 ooperf 后第
    // 二大常驻面）。可见面走补查：
    // - usage/help：`command_usage`/`command_help` 对对象键回固定文本；
    // - category：`command_category()` 对对象键回 Extension。
    interp.note_cmd_mutation();
}

fn register_oo_command(interp: &mut Interp, key: &str, usage: &'static str, func: crate::command::CommandFunc) {
    if interp.commands.insert(key.to_string(), func).is_none() {
        interp.note_new_command(key);
    }
    interp
        .command_categories
        .insert(key.to_string(), crate::command::CommandCategory::Extension);
    interp.command_meta.insert(
        key.to_string(),
        crate::command::CommandMeta { usage, help: "TclOO command" },
    );
    interp.note_cmd_mutation();
}

/// The definition words.  tclsh 8.6.17 exposes them as *native* commands
/// in `::oo::define` / `::oo::objdefine` (`info procs ::oo::define::*` is
/// empty), with the four slot words (`variable`/`filter`/`mixin`/
/// `superclass` and the objdefine triple minus `superclass`/`class`)
/// implemented by slot *objects* — instances of `::oo::Slot`.  rtcl keeps
/// the same shape: every word is a native command whose dispatcher defers
/// to the def machinery; the slot objects additionally exist in the object
/// table so `info object class ::oo::define::variable` → `::oo::Slot`.
///
/// Insertion order per namespace table (tclhash replay-verified against
/// `info commands ::oo::define::*` / `::oo::objdefine::*`).  9.1 新增
/// `definitionnamespace`（仅 define 侧——objdefine 词表没有它）与
/// `private`（TIP500，两侧都有）。
const DEFINE_WORDS: &[&str] = &[
    "method", "forward", "unexport", "mixin", "superclass", "variable", "self",
    "renamemethod", "filter", "export", "deletemethod", "destructor", "constructor",
    "definitionnamespace", "private", "property",
];
/// Slot words: implemented by `::oo::Slot` instance objects.
const DEFINE_SLOTS: &[&str] = &["mixin", "superclass", "variable", "filter"];
const OBJDEFINE_WORDS: &[&str] = &[
    "class", "forward", "export", "method", "renamemethod", "filter", "variable",
    "unexport", "deletemethod", "mixin", "private", "property",
];
const OBJDEFINE_SLOTS: &[&str] = &["filter", "variable", "mixin"];
/// `::oo::Helpers` — the per-method helpers.  tclsh puts `self`/`next`/
/// `nextto` in this namespace and puts it on every object namespace's
/// path; rtcl keeps its per-object registration (dispatch-identical) but
/// exposes the namespace with the same three commands and remaps
/// `namespace which` (the visibility surface is what's user-visible).
const HELPERS_ORDER: &[&str] = &["nextto", "self", "next"];
/// `::oo::InfoClass` / `::oo::InfoObject` subcommand words, in the
/// namespace-table insertion order (== iteration order; replay-verified).
const INFOCLASS_ORDER: &[&str] = &[
    "instances", "mixins", "subclasses", "variables", "definition", "filters",
    "methodtype", "call", "forward", "superclasses", "constructor", "destructor",
    "methods", "properties", "definitionnamespace",
];
const INFOOBJECT_ORDER: &[&str] = &[
    "mixins", "definition", "filters", "variables", "methodtype", "call",
    "forward", "isa", "namespace", "methods", "vars", "class", "creationid",
];

/// Create the core classes and commands.  Called once from `Interp::new`.
pub(crate) fn init(interp: &mut Interp) {
    interp.ensure_ns_path("::oo");
    // ::oo child-namespace insertion order — solved (specs/tclhash fit
    // machinery) to reproduce tclsh 8.6.17's `namespace children ::oo` in
    // BOTH the fresh-boot state (15 children) and the oo4 x2 state (33
    // children after user objects); replay-verified.
    for ns in [
        "::oo::Obj7", "::oo::Obj6", "::oo::define", "::oo::Obj10", "::oo::Helpers",
        "::oo::Obj9", "::oo::Obj2", "::oo::InfoObject", "::oo::InfoClass",
        "::oo::Obj5", "::oo::Obj1", "::oo::Obj3", "::oo::Obj8", "::oo::objdefine",
        "::oo::Obj4",
    ] {
        interp.ensure_ns_path(ns);
    }

    // ::oo::object — the root class.  `destroy` is its own (core) method so
    // that `info class methods oo::object` shows it and every instance's
    // must-be list ends with `destroy`.  TIP524 锁定值：oo::object 的
    // instance 定义命名空间锁在 ::oo::objdefine（oo-42.3）。
    let mut root = OoClass {
        ns: interp.oo.intern_name("::oo::Obj1"),
        epoch: 1,
        defns_instance: Some("::oo::objdefine".to_string()),
        ..Default::default()
    };
    root.methods.push(("destroy".to_string(), builtin_method(interp, "destroy")));
    // D-43⑤：oo::object 私有核心方法（tclsh must-be 清单含它们）。
    // D-43⑤：这四个是**私有**核心方法（tclsh：外部 o varname 报
    // unknown；must-be 清单仅在 my 私有调用路径列出）。
    for core in ["variable", "varname", "eval", "<cloned>"] {
        let mut md = builtin_method(interp, core);
        md.exported = false;
        root.methods.push((core.to_string(), md));
    }
    interp.oo.classes.insert("::oo::object".to_string(), root);
    let oid = interp.oo.intern_name("::oo::object");
    interp.oo.creation_order.push(oid);
    { let a = interp.oo.intern_name("::oo::Obj1"); let b = interp.oo.intern_name("::oo::object"); interp.oo.ns_to_owner.insert(a, b); }

    // ::oo::class — the metaclass.  Its instances are every class object:
    // the bootstrap trio (oo::object, oo::class, oo::Slot — creation
    // order, `info class instances oo::class` oracle) plus all user
    // classes (classes resolve to the metaclass via object_class_of).
    let mut metaclass =
        OoClass {
            ns: interp.oo.intern_name("::oo::Obj2"),
            epoch: 2,
            superclasses: vec!["::oo::object".to_string()],
            // TIP524 锁定值：oo::class 的 class 定义命名空间锁在
            // ::oo::define（oo-42.6/42.7）。
            defns_class: Some("::oo::define".to_string()),
            ..Default::default()
        };
    metaclass.methods.push(("create".to_string(), builtin_method(interp, "create")));
    metaclass.methods.push(("new".to_string(), builtin_method(interp, "new")));
    interp.oo.classes.insert("::oo::class".to_string(), metaclass);
    let cid = interp.oo.intern_name("::oo::class");
    interp.oo.creation_order.push(cid);
    { let a = interp.oo.intern_name("::oo::Obj2"); let b = interp.oo.intern_name("::oo::class"); interp.oo.ns_to_owner.insert(a, b); }

    // ::oo::Slot — the slot class tclsh ships as a direct subclass of
    // oo::object.  Its exported methods are the slot operations
    // (`-clear`/`-append`/`-set`, insertion order replaying to tclsh's
    // `-clear -append -set` iteration); its instances are the eleven slot
    // objects below (creation order = tclsh's `info class instances
    // oo::Slot`).
    let slot_methods = vec![
        ("-clear".to_string(), plain_method(interp)),
        ("-set".to_string(), plain_method(interp)),
        ("-append".to_string(), plain_method(interp)),
    ];
    interp.oo.classes.insert(
        "::oo::Slot".to_string(),
        OoClass {
            ns: interp.oo.intern_name("::oo::Obj3"),
            epoch: 3,
            superclasses: vec!["::oo::object".to_string()],
            methods: slot_methods,
            ..Default::default()
        },
    );
    let sid = interp.oo.intern_name("::oo::Slot");
    interp.oo.creation_order.push(sid);
    { let a = interp.oo.intern_name("::oo::Obj3"); let b = interp.oo.intern_name("::oo::Slot"); interp.oo.ns_to_owner.insert(a, b); }

    // The eleven slot objects (instances of ::oo::Slot, namespaces
    // Obj4..14 — tclsh 9.1 burns Obj1..Obj14 on object+class+Slot+11
    // slots, then Obj15..Obj19 on singleton/SingletonInstance/abstract/
    // configuresupport::configurable/configurable (created below); the
    // first user object is ::oo::Obj20).  Creation order (drives
    // `info class instances oo::Slot` — oo-34.2 的 11 元清单含 4 个
    // configuresupport property slot) — their COMMAND registration notes
    // land at the definition word positions below.
    let slots: [(&str, &str, &str); 11] = [
        ("::oo::define::filter", "::oo::Obj4", "filter"),
        ("::oo::define::mixin", "::oo::Obj5", "mixin"),
        ("::oo::define::superclass", "::oo::Obj6", "superclass"),
        ("::oo::define::variable", "::oo::Obj7", "variable"),
        ("::oo::objdefine::filter", "::oo::Obj8", "filter"),
        ("::oo::objdefine::mixin", "::oo::Obj9", "mixin"),
        ("::oo::objdefine::variable", "::oo::Obj10", "variable"),
        ("::oo::configuresupport::readableproperties", "::oo::Obj11", ""),
        ("::oo::configuresupport::writableproperties", "::oo::Obj12", ""),
        ("::oo::configuresupport::objreadableproperties", "::oo::Obj13", ""),
        ("::oo::configuresupport::objwritableproperties", "::oo::Obj14", ""),
    ];
    // ::oo::configuresupport — 9.1 boot 即建的 ns（tclOO.c
    // InitFoundation），4 个 property slot 对象住在这里。
    interp.ensure_ns_path("::oo::configuresupport");
    let slot_class_id = interp.oo.intern_name("::oo::Slot");
    for (i, (key, ns, word)) in slots.into_iter().enumerate() {
        let nid = interp.oo.intern_name(ns);
        let kid = interp.oo.intern_name(key);
        interp.oo.objects.insert(key, OoObject::new(nid, i + 4, slot_class_id));
        interp.oo.ns_to_owner.insert(nid, kid);
        interp.oo.creation_order.push(kid);
        if !word.is_empty() {
            interp.oo.slot_words.insert(key.to_string(), word.to_string());
        }
    }

    // ::oo commands, in the ::oo namespace-table insertion order
    // (tclhash replay of `info commands ::oo::*`).
    register_oo_command(interp, "::oo::UnknownDefinition", "?arg ...?", cmd_oo_unknown_definition);
    register_object_command(interp, "::oo::class", cmd_oo_object);
    register_oo_command(interp, "::oo::objdefine", "objectName arg ?arg ...?", cmd_oo_objdefine);
    register_oo_command(interp, "::oo::InfoClass", "subcommand ?arg ...?", cmd_oo_infoclass);
    register_object_command(interp, "::oo::Slot", cmd_oo_object);
    register_object_command(interp, "::oo::object", cmd_oo_object);
    register_oo_command(interp, "::oo::define", "className arg ?arg ...?", cmd_oo_define);
    register_oo_command(interp, "::oo::copy", "sourceName ?targetName? ?targetNamespace?", cmd_oo_copy);
    register_oo_command(interp, "::oo::InfoObject", "subcommand ?arg ...?", cmd_oo_infoobject);
    register_oo_command(interp, "::tcl::oo::def", "word ?arg ...?", cmd_oo_def);

    // Definition words as native commands in ::oo::define / ::oo::objdefine
    // (tclsh: `info procs ::oo::define::*` is empty), in the namespace
    // table insertion order; slot words register their slot OBJECT's
    // command (cmd_oo_slot) at the word's position.
    for word in DEFINE_WORDS {
        let key = format!("::oo::define::{}", word);
        if DEFINE_SLOTS.contains(&word) {
            register_object_command(interp, &key, cmd_oo_slot);
        } else {
            register_define_word(interp, "::oo::define", word);
        }
    }
    for word in OBJDEFINE_WORDS {
        let key = format!("::oo::objdefine::{}", word);
        if OBJDEFINE_SLOTS.contains(&word) {
            register_object_command(interp, &key, cmd_oo_slot);
        } else {
            register_define_word(interp, "::oo::objdefine", word);
        }
    }

    // ::oo::Helpers — self/next/nextto (nextto newly implemented).
    register_oo_command(interp, "::oo::Helpers::nextto", "className ?arg ...?", cmd_oo_nextto);
    register_oo_command(interp, "::oo::Helpers::self", "subcommand ?arg ...?", cmd_oo_self);
    register_oo_command(interp, "::oo::Helpers::next", "?arg ...?", cmd_oo_next);
    register_oo_command(
        interp,
        "::oo::Helpers::classvariable",
        "variableName ?arg ...?",
        cmd_oo_classvariable,
    );

    // ::oo::InfoClass / ::oo::InfoObject subcommand natives — direct
    // delegation to the info machinery with the invoked name as the usage
    // prefix (tclsh: `::oo::InfoClass::forward A` names itself in wrong-args).
    for word in INFOCLASS_ORDER {
        let key = format!("::oo::InfoClass::{}", word);
        register_oo_command(interp, &key, "?arg ...?", cmd_oo_infoclass_sub);
        interp.oo.slot_words.insert(key, word.to_string());
    }
    for word in INFOOBJECT_ORDER {
        let key = format!("::oo::InfoObject::{}", word);
        register_oo_command(interp, &key, "?arg ...?", cmd_oo_infoobject_sub);
        interp.oo.slot_words.insert(key, word.to_string());
    }

    // The nine 9.1 TclOO additions are created before user code:
    // Obj15 oo::singleton, Obj16 oo::SingletonInstance, Obj17
    // oo::abstract, Obj18 oo::configuresupport::configurable, Obj19
    // oo::configurable.  singleton/abstract/configurable are metaclasses
    // (superclass oo::class); SingletonInstance and
    // configuresupport::configurable are plain classes.
    let extra_classes: [(&str, &str, usize, &str); 5] = [
        ("::oo::singleton", "::oo::Obj15", 15, "::oo::class"),
        ("::oo::SingletonInstance", "::oo::Obj16", 16, "::oo::object"),
        ("::oo::abstract", "::oo::Obj17", 17, "::oo::class"),
        ("::oo::configuresupport::configurable", "::oo::Obj18", 18, "::oo::object"),
        ("::oo::configurable", "::oo::Obj19", 19, "::oo::class"),
    ];
    for (key, ns, epoch, superclass) in extra_classes {
        let nid = interp.oo.intern_name(ns);
        let kid = interp.oo.intern_name(key);
        interp.oo.classes.insert(
            key,
            OoClass {
                ns: nid,
                epoch,
                superclasses: vec![superclass.to_string()],
                ..Default::default()
            },
        );
        interp.oo.ns_to_owner.insert(nid, kid);
        interp.oo.creation_order.push(kid);
        register_object_command(interp, key, cmd_oo_object);
    }

    // tclsh 9.1 的 ObjN 计数器在用户代码前已消耗到 19（object/class/
    // Slot=Obj1..3、11 个 slot=Obj4..14、singleton 系 5 个=Obj15..19；
    // 可观察的核心名仍是 oo::object=Obj1 / oo::class=Obj2）。首个用户
    // 对象是 ::oo::Obj20（tclsh 9.1.0 实测）。
    interp.oo.next_obj_id = 19;
}

/// Register one definition word as a native command under `ns`.
fn register_define_word(interp: &mut Interp, ns: &str, word: &str) {
    let key = format!("{}::{}", ns, word);
    register_oo_command(interp, &key, "?arg ...?", cmd_oo_define_word);
    interp.oo.slot_words.insert(key, word.to_string());
}

/// A plain (Tcl-bodied, exported) method with an empty body — the slot
/// operations (-clear/-append/-set) are exported so `info class methods
/// oo::Slot` lists them (tclsh oracle); they never execute via dispatch
/// (the Slot object's own dispatch walks its class chain oo::class→
/// oo::object, not its own method table — `::oo::Slot -clear` stays
/// `unknown method "-clear": must be create, destroy or new`).
fn plain_method(interp: &Interp) -> MethodDef {
    MethodDef {
        params: Vec::new().into(),
        body: interp.oo.intern_name(""),
        exported: true,
        kind: MethodKind::Tcl,
        proc_memo: fresh_memo(),
        head_cache: RefCell::new(None),
    }
}

// ── namespace helpers ──────────────────────────────────────────────────

/// Ensure a namespace and its ancestors exist (local copy of the namespace
/// module's `ensure_namespace`, which is private).
/// Canonical candidates for an as-typed object name.
fn object_key_candidates(interp: &Interp, typed: &str) -> Vec<String> {
    if typed.starts_with("::") {
        vec![normalise(typed)]
    } else {
        vec![qualify(lookup_ns(interp), typed), format!("::{}", typed)]
    }
}

/// The namespace a command word is being resolved in: the current one — or,
/// for a `tailcall` target, the one its command was looked up in
/// ([`Interp::cmd_lookup_in`]).  tclsh resolves a command once; the
/// command then knows where it lives, however far the caller's namespace
/// is from that.  The OO dispatchers resolve their word a second time
/// (`my` for its object, the object commands for their key), and that
/// second resolution belongs to the first one's namespace.
#[inline]
fn lookup_ns(interp: &Interp) -> &str {
    interp
        .cmd_lookup_in
        .as_deref()
        .unwrap_or(&interp.current_namespace)
}

/// Resolve an as-typed name to a canonical interned object/class key (`&'static str`).
fn resolve_object_key(interp: &Interp, typed: &str) -> Option<&'static str> {
    // Fast path for already-canonical `::...` names (e.g. `::oo::ObjN`,
    // `::P`, `::ns::o`): one O(1) FxHash probe directly against the
    // object/class tables, returning the interned `&'static str` with zero
    // allocations and without polluting `key_memo`.
    if typed.starts_with("::") && !typed.contains(":::") {
        if let Some((k, _)) = interp.oo.objects.get_key_value(typed) {
            return Some(k);
        }
        if let Some((k, _)) = interp.oo.classes.get_key_value(typed) {
            return Some(k);
        }
        return None;
    }
    // Unqualified name memo (only `Some` results cached so anonymous
    // `oo_new` creation never invalidates a cached `None`).
    {
        let intern = interp.oo.interner.borrow();
        if let (Some(ns_id), Some(typed_id)) = (
            intern.lookup(lookup_ns(interp)),
            intern.lookup(typed),
        ) {
            let memo = interp.oo.key_memo.borrow();
            if let Some(inner) = memo.get(&ns_id) {
                if let Some((stamp, k)) = inner.get(&typed_id) {
                    if *stamp == interp.oo.mutation_ctr {
                        return *k;
                    }
                }
            }
        }
    }
    let resolved: Option<&'static str> = (|| {
        for cand in object_key_candidates(interp, typed) {
            if let Some((k, _)) = interp.oo.objects.get_key_value(cand.as_str()) {
                return Some(k);
            }
            if let Some((k, _)) = interp.oo.classes.get_key_value(cand.as_str()) {
                return Some(k);
            }
        }
        None
    })();
    if resolved.is_some() {
        let ns_id = interp.oo.intern_name(lookup_ns(interp));
        let typed_id = interp.oo.intern_name(typed);
        let mut memo = interp.oo.key_memo.borrow_mut();
        const KEY_MEMO_NS_MAX: usize = 64;
        const KEY_MEMO_NAME_MAX: usize = 256;
        if memo.len() >= KEY_MEMO_NS_MAX && !memo.contains_key(&ns_id) {
            memo.clear();
        }
        let inner = memo.entry(ns_id).or_default();
        if inner.len() >= KEY_MEMO_NAME_MAX {
            inner.clear();
        }
        inner.insert(typed_id, (interp.oo.mutation_ctr, resolved));
    }
    resolved
}

/// Does a command (builtin, proc, ensemble or alias) exist under this
/// canonical key?
fn command_exists_any(interp: &Interp, canonical: &str) -> bool {
    if interp.procs.contains_key(canonical)
        || interp.commands.contains_key(canonical)
        || interp.ensembles.contains_key(canonical)
        || interp.import_aliases.contains_key(canonical)
        || interp.aliases.contains_key(canonical)
    {
        return true;
    }
    if interp.oo.resolve_virtual_my_owner(canonical).is_some() {
        return true;
    }
    let bare = canonical.trim_start_matches(':');
    if !bare.contains("::") && bare != canonical {
        return interp.commands.contains_key(bare) || interp.procs.contains_key(bare);
    }
    false
}

// ── C3 linearisation ───────────────────────────────────────────────────

fn linearize(interp: &Interp, class: &str) -> Vec<String> {
    let mut cache: HashMap<String, Vec<String>> = HashMap::new();
    lin_rec(interp, class, &mut cache, 0)
}

fn lin_rec(
    interp: &Interp,
    class: &str,
    cache: &mut HashMap<String, Vec<String>>,
    depth: usize,
) -> Vec<String> {
    if depth > 64 {
        return vec![class.to_string()];
    }
    if let Some(cached) = cache.get(class) {
        return cached.clone();
    }
    // Superclasses only: TclOO prepends each class's mixins per class in
    // build_chain; folding mixins into the C3 merge can deadlock it.
    let parents: Vec<String> = match interp.oo.classes.get(class) {
        Some(cls) => cls.superclasses.clone(),
        None => vec![],
    };
    let mut lists: Vec<Vec<String>> =
        parents.iter().map(|p| lin_rec(interp, p, cache, depth + 1)).collect();
    lists.push(parents.clone());

    let mut out = vec![class.to_string()];
    loop {
        // Pick the first head that appears in no tail.
        let mut picked: Option<String> = None;
        'outer: for list in &lists {
            if let Some(head) = list.first() {
                let in_tail = lists.iter().any(|l| l.iter().skip(1).any(|x| x == head));
                if !in_tail {
                    picked = Some(head.clone());
                    break 'outer;
                }
            }
        }
        match picked {
            Some(p) => {
                for list in lists.iter_mut() {
                    list.retain(|x| *x != p);
                }
                out.push(p);
            }
            None => break,
        }
    }
    cache.insert(class.to_string(), out.clone());
    out
}

// ── method chains ──────────────────────────────────────────────────────

/// Push one class's method-table match, honouring the `hidden` set.
fn push_class_entry(
    interp: &Interp,
    class: &str,
    method: &str,
    include_private: bool,
    hidden: &mut HashSet<String>,
    out: &mut Vec<ChainEntry>,
) {
    let cls = match interp.oo.classes.get(class) {
        Some(c) => c,
        None => return,
    };
    if cls.hidden.iter().any(|h| h == method) {
        hidden.insert(method.to_string());
    }
    if hidden.contains(method) {
        return;
    }
    if let Some((_, def)) = cls.methods.iter().find(|(n, _)| n == method) {
        let cid = interp.oo.intern_name(class);
        if (def.exported || include_private)
            && !out.iter().any(|e| e.owner == Owner::Class(cid))
        {
            out.push(ChainEntry {
                vars: Some(Rc::clone(&cls.variables)),
                owner: Owner::Class(cid),
                def: def.clone(),
            });
            hidden.remove(method);
        }
    }
}

/// Build the resolution chain for `method` on object/class `key`.
/// First match wins; the whole chain is kept for `next`.
fn build_chain(interp: &Interp, key: &str, method: &str, include_private: bool) -> Vec<ChainEntry> {
    let mut out: Vec<ChainEntry> = Vec::new();
    let mut hidden: HashSet<String> = HashSet::new();

    if let Some(obj) = interp.oo.objects.get(key) {
        // `oo::objdefine o unexport m` makes the method private to the
        // object: an outside call does not find it, `my m` still does.
        // The object's list feeds the same set the class-level `unexport`
        // uses for the chain, and gates the object's own table too.
        let obj_hides = |m: &str| !include_private && obj.hidden().iter().any(|h| h == m);
        hidden.extend(obj.hidden().iter().filter(|_| !include_private).cloned());
        // tclsh 8.6.17 解析序（实测钉形）：**对象 mixin 先于对象自有
        // 方法**，再类链——`oo::objdefine o method m` 与 mixin 同名时
        // mixin 的 m 先跑，其 `next` 落到对象自有方法（随后类链）。
        for m in obj.mixins() {
            for c in linearize(interp, m) {
                push_class_entry(interp, &c, method, include_private, &mut hidden, &mut out);
            }
        }
        if let Some((_, def)) = obj.methods().iter().find(|(n, _)| n == method) {
            if (def.exported || include_private) && !obj_hides(method) {
                out.push(ChainEntry {
                    vars: obj.variables_opt().cloned(),
                    owner: Owner::Object,
                    def: def.clone(),
                });
            }
        }
        for c in linearize(interp, interp.oo.name_of(obj.class)) {
            let mixins = interp.oo.classes.get(&c).map(|x| x.mixins.clone()).unwrap_or_default();
            for mx in &mixins {
                for c2 in linearize(interp, mx) {
                    push_class_entry(interp, &c2, method, include_private, &mut hidden, &mut out);
                }
            }
            push_class_entry(interp, &c, method, include_private, &mut hidden, &mut out);
        }
        return out;
    }

    if let Some(cls) = interp.oo.classes.get(key) {
        // The class as an object: its per-object mixins first, then its
        // own per-object table, then the metaclass chain（与实例同序）。
        for m in &cls.obj_mixins {
            for c in linearize(interp, m) {
                push_class_entry(interp, &c, method, include_private, &mut hidden, &mut out);
            }
        }
        if let Some((_, def)) = cls.obj_methods.iter().find(|(n, _)| n == method) {
            if def.exported || include_private {
                out.push(ChainEntry {
                    vars: Some(Rc::clone(&cls.obj_variables)),
                    owner: Owner::Object,
                    def: def.clone(),
                });
            }
        }
        for c in linearize(interp, "::oo::class") {
            let mixins = interp.oo.classes.get(&c).map(|x| x.mixins.clone()).unwrap_or_default();
            for mx in &mixins {
                for c2 in linearize(interp, mx) {
                    push_class_entry(interp, &c2, method, include_private, &mut hidden, &mut out);
                }
            }
            push_class_entry(interp, &c, method, include_private, &mut hidden, &mut out);
        }
    }
    out
}

/// All (name, entry) pairs reachable from `key`, in resolution order.
fn full_walk(interp: &Interp, key: &str) -> Vec<(String, ChainEntry)> {
    let mut out: Vec<(String, ChainEntry)> = Vec::new();
    let mut hidden: HashSet<String> = HashSet::new();

    macro_rules! take_class {
        ($class:expr) => {
            if let Some(cls) = interp.oo.classes.get(&$class) {
                for h in &cls.hidden {
                    if !out.iter().any(|(n, _)| n == h) {
                        hidden.insert(h.clone());
                    }
                }
                for (name, def) in &cls.methods {
                    if !out.iter().any(|(n, _)| n == name) && !hidden.contains(name) {
                        out.push((name.clone(), ChainEntry {
                            vars: Some(Rc::clone(&cls.variables)),
                            owner: Owner::Class(interp.oo.intern_name(&$class)),
                            def: def.clone(),
                        }));
                        hidden.remove(name);
                    }
                }
            }
        };
    }

    if let Some(obj) = interp.oo.objects.get(key) {
        for m in obj.mixins() {
            for c in linearize(interp, m) {
                take_class!(c);
            }
        }
        for (name, def) in obj.methods() {
            if !out.iter().any(|(n, _)| n == name) {
                out.push((name.clone(), ChainEntry {
                    vars: obj.variables_opt().cloned(),
                    owner: Owner::Object,
                    def: def.clone(),
                }));
            }
        }
        for c in linearize(interp, interp.oo.name_of(obj.class)) {
            let mixins = interp.oo.classes.get(&c).map(|x| x.mixins.clone()).unwrap_or_default();
            for mx in &mixins {
                for c2 in linearize(interp, mx) {
                    take_class!(c2);
                }
            }
            take_class!(c);
        }
        return out;
    }

    if let Some(cls) = interp.oo.classes.get(key) {
        for m in &cls.obj_mixins {
            for c in linearize(interp, m) {
                take_class!(c);
            }
        }
        for (name, def) in &cls.obj_methods {
            if !out.iter().any(|(n, _)| n == name) {
                out.push((name.clone(), ChainEntry {
                    vars: Some(Rc::clone(&cls.obj_variables)),
                    owner: Owner::Object,
                    def: def.clone(),
                }));
            }
        }
        for c in linearize(interp, "::oo::class") {
            let mixins = interp.oo.classes.get(&c).map(|x| x.mixins.clone()).unwrap_or_default();
            for mx in &mixins {
                for c2 in linearize(interp, mx) {
                    take_class!(c2);
                }
            }
            take_class!(c);
        }
    }
    out
}

/// Owner-specific variable declarations for a chain entry.
fn owner_variables<'a>(
    interp: &'a Interp,
    owner: &'a Owner,
    key: &str,
) -> Option<&'a Rc<Vec<String>>> {
    match owner {
        Owner::Object => match interp.oo.objects.get(key) {
            Some(o) => o.variables_opt(),
            None => interp.oo.classes.get(key).map(|c| &c.obj_variables),
        },
        Owner::Class(cid) => interp.oo.classes.get(interp.oo.name_of(*cid)).map(|cls| &cls.variables),
    }
}

// ── active-method context ──────────────────────────────────────────────

/// Topmost live active-method entry (dropping stale ones).
fn top_active(interp: &mut Interp) -> Option<ActiveMethod> {
    loop {
        let a = interp.oo.active.last()?;
        if interp.frames.len() > a.frame_depth {
            return Some(a.clone());
        }
        interp.oo.active.pop();
    }
}

fn cleanup_active(interp: &mut Interp) {
    let len = interp.frames.len();
    while let Some(a) = interp.oo.active.last() {
        if a.frame_depth >= len {
            interp.oo.active.pop();
        } else {
            break;
        }
    }
}

// ── messages ───────────────────────────────────────────────────────────

fn render_or_list(items: &[String]) -> String {
    match items.len() {
        0 => String::new(),
        1 => items[0].clone(),
        n => format!("{} or {}", items[..n - 1].join(", "), items[n - 1]),
    }
}

/// Tcl_GetIndexFromObj-style alternatives: an Oxford comma for 3+ items
/// (`a, b, or c`), no comma for 2.  TclOO's hand-built "unknown method"
/// list instead uses [`render_or_list`] (no Oxford comma).
fn render_or_list_oxford(items: &[String]) -> String {
    match items.len() {
        0 => String::new(),
        1 => items[0].clone(),
        2 => format!("{} or {}", items[0], items[1]),
        n => format!("{}, or {}", items[..n - 1].join(", "), items[n - 1]),
    }
}

/// `unknown method "x": must be ...` — exported chain names + `destroy`,
/// with `new` suppressed on `::oo::class` itself.
///
/// `include_private`（`my` 分派）：清单是**私有视图**——链上全部方法名
/// （含 unexport / 对象级 hidden）、核心私有方法（`<cloned>`/`eval`/
/// `variable`/`varname`）与始终存在的 `unknown`（tclsh 8.6.17 实测：
/// `<cloned>, a, destroy, eval, own, unknown, variable or varname`，
/// 字节序排序）；外部调用只见导出方法 + destroy。
fn unknown_method_error(
    interp: &mut Interp,
    key: &str,
    typed: &str,
    method: &str,
    include_private: bool,
) -> Error {
    let hidden: Vec<String> = interp
        .oo
        .objects
        .get(key)
        .map(|o| o.hidden().to_vec())
        .unwrap_or_default();
    let walk = full_walk(interp, key);
    let fw: Vec<String> = walk.iter().map(|(n, _)| n.clone()).collect();
    let mut names: Vec<String> = Vec::new();
    for (name, entry) in &walk {
        let visible = entry.def.exported && !hidden.contains(name);
        if (visible || include_private) && !names.contains(name) {
            names.push(name.clone());
        }
    }
    if include_private {
        // 核心私有方法与全部链名已由上面的 include_private 分支收齐；
        // `unknown` 无实体也进清单（`my` 的转调兜底名）。
        names.push("unknown".to_string());
    } else if fw.iter().any(|n| n == "destroy") {
        // destroy 的可见性与 full_walk 一致——类链 hidden（unexport
        // destroy）已在 walk 里排除，这里不能凭对象 hidden 无条件重推
        // （否则全隐藏判定永不触发——实测回归点）。
        names.push("destroy".to_string());
    }
    if key == "::oo::class" {
        names.retain(|n| n != "new");
    }
    names.sort();
    names.dedup();
    // D-41⑥：全部可见方法被隐藏（如 unexport destroy）时的消息。
    // 键用 canonical（tclsh ::o）。
    if names.is_empty() {
        return Error::Msg(format!(
            "object \"{}\" has no visible methods",
            key
        ));
    }
    let _ = typed;
    // tclsh's core `unknown` method raises this error with that code —
    // for an object command and for `my` alike, the name as typed.
    super::list::set_error_code(interp, &format!("TCL LOOKUP METHOD {}", method));
    Error::Msg(format!(
        "unknown method \"{}\": must be {}",
        method,
        render_or_list(&names)
    ))
}

/// `X does not refer to an object` — or `… to a class` — with tclsh's
/// errorCode (`TCL LOOKUP OBJECT X` / `TCL LOOKUP CLASS X`, the name as
/// typed): every TclOO lookup failure raises both, whatever command it is
/// that wanted the object.  A macro, not a function: it installs the code
/// on the interpreter and hands back the error, and most callers are in a
/// position to borrow neither twice.
macro_rules! does_not_refer {
    ($interp:expr, $kind_obj:expr, $typed:expr) => {{
        let typed: &str = $typed;
        // errorCode is a 4-element Tcl list; the name element is rendered
        // with ordinary list quoting (`{}` when empty, `{a b}` for a name
        // with spaces, bare for a simple word).
        if $kind_obj {
            super::list::set_error_code(
                $interp,
                &format!("TCL LOOKUP OBJECT {}", crate::value::tcl_quote(typed)),
            );
            Error::Msg(format!("{} does not refer to an object", typed))
        } else {
            super::list::set_error_code(
                $interp,
                &format!("TCL LOOKUP CLASS {}", crate::value::tcl_quote(typed)),
            );
            Error::Msg(format!("{} does not refer to a class", typed))
        }
    }};
}

// ── method execution ───────────────────────────────────────────────────

/// Execute chain entry `index` for object `key` (`typed` = as-typed object
/// name, used in messages and `info level 0`).
#[allow(clippy::too_many_arguments)]
fn exec_chain_entry(
    interp: &mut Interp,
    key_id: u32,
    method_id: u32,
    index: usize,
    chain: &Rc<Vec<ChainEntry>>,
    call_args: &[Value],
    typed: &str,
    typed_val: &Value,
    fresh_chain: bool,
) -> Result<Value> {
    let key: &'static str = interp.oo.name_of(key_id);
    let method: &'static str = interp.oo.name_of(method_id);
    let entry = &chain[index];
    match entry.def.kind.clone() {
        MethodKind::Builtin(name) => match name {
            "destroy" => {
                if !call_args.is_empty() {
                    return Err(Error::wrong_args_with_usage(typed, 2, 2 + call_args.len(), "destroy"));
                }
                destroy_object(interp, key, false)
            }
            "create" => oo_create(interp, key, call_args, typed),
            "new" => oo_new(interp, key, call_args, typed),
            "configure" => cmd_configure(interp, key, call_args, typed),
            // D-43⑤：my variable / my varname / my eval——对象 ns 语义
            // （variable 链接对象 ns 变量进当前帧；varname 出全名；eval
            // 在对象 ns 求值）。<cloned> 为复制钩子占位（oo::copy 另走
            // build_chain 探测）。
            "variable" => {
                let ns = object_ns_of(interp, key);
                let prev = std::mem::replace(&mut interp.current_namespace, Rc::from(ns));
                let mut a: Vec<Value> = vec![Value::from_str("variable")];
                a.extend_from_slice(call_args);
                let r = interp.dispatch_values(&a);
                interp.current_namespace = prev;
                r
            }
            "varname" => {
                let ns = object_ns_of(interp, key);
                let name = call_args.first().map(|v| v.as_str()).unwrap_or("");
                Ok(Value::from_str(&format!("{}::{}", ns, name)))
            }
            "eval" => {
                let ns = object_ns_of(interp, key);
                let prev = std::mem::replace(&mut interp.current_namespace, Rc::from(ns));
                let script = call_args
                    .iter()
                    .map(|v| v.as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                let r = interp.eval(&script);
                interp.current_namespace = prev;
                r
            }
            "<cloned>" => Ok(Value::empty()),
            _ => Ok(Value::empty()),
        },
        MethodKind::Forward { cmd, prefix } => {
            let mut args: Vec<Value> = vec![Value::from_str(&cmd)];
            for p in &prefix {
                args.push(Value::from_str(p));
            }
            args.extend_from_slice(call_args);
            interp.dispatch_values(&args)
        }
        MethodKind::Tcl => {
            // tclsh compiles a method body once and caches the compiled
            // form on the method record; rtcl rebuilt this ProcDef per
            // call — two full-body String copies plus the bytecode
            // cache's full-text probe inside call_proc's eval (and no
            // compiled form at all, so the body ran tree-walked).  The
            // body is `def.body` verbatim; the owner's `variable`
            // declarations ride frame_prelink into call_proc's frame
            // setup (the same link, without dispatching a `variable`
            // command per name per call).  Memoised on the MethodDef;
            // a `variable` change rebuilds via the snapshot compare.
            // The def namespace rides the same value the frame install
            // would use (the object's namespace) — computed before the
            // memo build so the prelink list can pre-resolve each name.
            let ns_id = object_ns_id_of(interp, key);
            let ns = interp.oo.name_of(ns_id);
            let (proc_def, prelink) = {
                // Hint only for chains straight from the stamp-checked
                // memo; `next`/cold paths keep the live probe so a
                // mid-body `variable` declaration is observed there.
                let vars_hint = if fresh_chain { entry.vars.as_ref() } else { None };
                memoised_proc_def(interp, &entry.owner, key, &entry.def, method_id, ns_id, vars_hint)
            };
            if let Some(pl) = prelink {
                interp.frame_prelink = Some(pl);
            }

            // Argument head (typed, method Values) from the MethodDef's
            // cache when the typed name matches the last call site; the
            // vector itself comes from the pool — steady-state method
            // calls allocate nothing for the dispatch arguments.
            let mut args = interp.oo.args_pool.pop().unwrap_or_default();
            args.clear();
            {
                let mut hc = entry.def.head_cache.borrow_mut();
                match hc.as_mut() {
                    // Identity, not text: the cached handle stays alive in
                    // the cell, so pointer equality implies equal text — a
                    // different allocation with look-alike text misses and
                    // rebuilds (correct, just cold).  The method word rides
                    // along: `renamemethod` moves this def (and its cell)
                    // under a new name, and the old head would replay the
                    // stale name in `info level 0`.
                    Some((t, m, h0, h1))
                        if t.same_allocation(typed_val) && *m == method_id =>
                    {
                        args.push(h0.clone());
                        args.push(h1.clone());
                    }
                    _ => {
                        let h0 = Value::from_str(typed);
                        let h1 = Value::from_str(method);
                        args.push(h0.clone());
                        args.push(h1.clone());
                        *hc = Some((typed_val.clone(), method_id, h0, h1));
                    }
                }
            }
            args.extend_from_slice(call_args);

            interp.oo.active.push(ActiveMethod {
                obj: key_id,
                method: method_id,
                chain: Rc::clone(chain),
                index,
                frame_depth: interp.frames.len(),
            });
            let r = interp.call_proc(&proc_def, &args, typed, Some(ns));
            cleanup_active(interp);
            args.clear();
            if interp.oo.args_pool.len() < 8 {
                interp.oo.args_pool.push(args);
            }
            r
        }
    }
}

/// Build the synthetic method [`ProcDef`] for `body` (already carrying
/// any `variable` link prefix).  The first parameter carries the invoked
/// method's name so arity errors read `wrong # args: should be
/// "obj m a b"` and `info level 0` is `obj m x`.
fn method_proc_def(
    body: &str,
    def_params: &[(String, Option<String>)],
    method: &str,
) -> ProcDef {
    let mut params: Vec<(String, Option<String>)> = vec![(method.to_string(), None)];
    params.extend(def_params.iter().cloned());
    ProcDef {
        params: Rc::new(params),
        body: Rc::from(body),
        statics: Rc::new(HashMap::new()),
        compiled: None,
    }
}

/// Memoised [`ProcDef`] for a method body: params/body/bytecode are pure
/// functions of (def, invoked method name, the owner's `variable` list —
/// the `link_prefix` input), so the assembled ProcDef is built and
/// compiled once and shared by every invocation (tclsh caches the
/// compiled body on its method record the same way).  Keyed by the
/// typed method name (params[0] feeds the arity-usage text and
/// `info level 0`) plus a snapshot of the owner's `variable` list; a
/// mismatch on either just rebuilds.  Method (re)definition installs a
/// fresh `MethodDef` (fresh cell), retiring the memo with its inputs; a
/// `variable` declaration change diverges the live list from the
/// snapshot (and bumps `mutation_ctr`, retiring the chain memo too).
/// `export` toggling is the only other in-place mutation and does not
/// enter the memo.  The shared `Rc<ProcDef>` is never written back: OO
/// statics are always empty, so `call_proc`'s `Rc::make_mut` write-back
/// cannot fire, and its per-call epoch/applicability gate keeps a stale
/// compiled form on the tree-walk exactly like a named proc's.
fn memoised_proc_def(
    interp: &mut Interp,
    owner: &Owner,
    key: &str,
    def: &MethodDef,
    method_id: u32,
    ns_id: u32,
    vars_hint: Option<&Rc<Vec<String>>>,
) -> (
    Rc<ProcDef>,
    Option<crate::interp::FramePrelink>,
) {
    let method: &'static str = interp.oo.name_of(method_id);
    let ns: &'static str = interp.oo.name_of(ns_id);
    // The owner's live `variable` list, by identity: the memo keys on the
    // `Rc`'s pointer (a declaration replaces the vector wholesale), so the
    // per-call check is one pointer compare — no table-content walk.
    let vars: Option<Rc<Vec<String>>> = match vars_hint {
        Some(v) => Some(Rc::clone(v)),
        None => owner_variables(interp, owner, key).cloned(),
    };
    // Memo identity: (invoked method NameId, owner-vars Rc identity) —
    // namespace-independent (see [`ProcMemoEntry`]).
    let same_identity = |e: &ProcMemoEntry| {
        e.method == method_id
            && match (&e.vars, &vars) {
                (None, None) => true,
                (Some(a), Some(b)) => Rc::ptr_eq(a, b),
                _ => false,
            }
    };
    // Hit: shared def + optional hot-links cache.  2-hit promotion via
    // `last_miss_ns`: single-pass sweeps over N objects use `Direct` with
    // zero persistent cache allocations, while any hot repeated instance
    // promotes into `hot_links` on its second call.
    let promote: Option<(Rc<ProcDef>, Rc<Vec<crate::interp::MethodVarSpec>>)> = {
        let mut memo = def.proc_memo.borrow_mut();
        if let Some(e) = memo.iter_mut().find(|e| same_identity(e)) {
            if e.var_specs.is_empty() {
                return (Rc::clone(&e.def), None);
            }
            if let Some((_, l)) = e.hot_links.iter().find(|(k, _)| *k == ns_id) {
                return (
                    Rc::clone(&e.def),
                    Some(crate::interp::FramePrelink::Cached(Rc::clone(l))),
                );
            }
            let second_hit = e.last_miss_ns == Some(ns_id);
            if second_hit {
                e.last_miss_ns = None;
                Some((Rc::clone(&e.def), Rc::clone(&e.var_specs)))
            } else {
                e.last_miss_ns = Some(ns_id);
                return (
                    Rc::clone(&e.def),
                    Some(crate::interp::FramePrelink::Direct {
                        ns,
                        specs: Rc::clone(&e.var_specs),
                    }),
                );
            }
        } else {
            None
        }
    };
    let (proc_def, var_specs) = match promote {
        Some(pair) => pair,
        None => {
            let empty: Vec<String> = Vec::new();
            let vars_slice: &[String] = vars.as_deref().unwrap_or(&empty);
            let body = interp.oo.name_of(def.body);
            let mut pd = method_proc_def(body, &def.params, method);
            let shadows = interp.shadowed_tier1_folds();
            let compiled = super::super::vm_exec::compile_proc_body(
                &pd.params,
                body,
                interp.tier1_epoch,
                &shadows,
                !interp.exec_traces.is_empty(),
            );
            if let Some(code) = &compiled {
                interp.const_pool_insert(code);
            }
            pd.compiled = compiled;
            let names: Vec<&str> = def.params.iter().map(|(p, _)| p.as_str()).collect();
            let specs: Vec<crate::interp::MethodVarSpec> = vars_slice
                .iter()
                .filter(|v| !names.contains(&v.as_str()))
                .map(|v| {
                    let slot = pd.compiled.as_ref().and_then(|c| {
                        c.locals()
                            .iter()
                            .position(|l| l == v.as_str())
                            .map(|i| i as u32)
                    });
                    crate::interp::MethodVarSpec {
                        name: Rc::from(v.as_str()),
                        slot,
                        has_colons: v.contains(':'),
                    }
                })
                .collect();
            let specs = Rc::new(specs);
            let proc_def = Rc::new(pd);
            let mut memo = def.proc_memo.borrow_mut();
            if memo.len() >= PROC_MEMO_MAX {
                memo.remove(0);
            }
            let empty_specs = specs.is_empty();
            memo.push(ProcMemoEntry {
                vars: vars.clone(),
                method: method_id,
                def: Rc::clone(&proc_def),
                var_specs: Rc::clone(&specs),
                hot_links: Vec::new(),
                last_miss_ns: if empty_specs { None } else { Some(ns_id) },
            });
            if empty_specs {
                return (proc_def, None);
            }
            return (
                proc_def,
                Some(crate::interp::FramePrelink::Direct { ns, specs }),
            );
        }
    };
    // 2-hit promotion into bounded `hot_links` (evict-oldest at cap 8).
    let links: Rc<Vec<crate::interp::PrelinkEntry>> = Rc::new(
        var_specs
            .iter()
            .map(|spec| {
                let (qualified, ns_part) =
                    crate::interp::commands::namespace::resolve_var_link(interp, ns, &spec.name);
                crate::interp::PrelinkEntry {
                    name: Rc::clone(&spec.name),
                    qualified,
                    ns_part,
                    registered: core::cell::Cell::new(false),
                    slot: spec.slot,
                }
            })
            .collect(),
    );
    {
        let mut memo = def.proc_memo.borrow_mut();
        if let Some(e) = memo.iter_mut().find(|e| same_identity(e)) {
            if let Some(pos) = e.hot_links.iter().position(|(k, _)| *k == ns_id) {
                e.hot_links.remove(pos);
            }
            if e.hot_links.len() >= PROC_HOT_LINKS_MAX {
                e.hot_links.remove(0);
            }
            e.hot_links.push((ns_id, Rc::clone(&links)));
        }
    }
    (proc_def, Some(crate::interp::FramePrelink::Cached(links)))
}

fn object_ns_id_of(interp: &Interp, key: &str) -> u32 {
    if let Some(o) = interp.oo.objects.get(key) {
        return o.ns;
    }
    if let Some(c) = interp.oo.classes.get(key) {
        return c.ns;
    }
    interp.oo.intern_name("::")
}

fn object_ns_of(interp: &Interp, key: &str) -> &'static str {
    if let Some(o) = interp.oo.objects.get(key) {
        return interp.oo.name_of(o.ns);
    }
    if let Some(c) = interp.oo.classes.get(key) {
        return interp.oo.name_of(c.ns);
    }
    "::"
}

/// Is the entry still the resolution this invocation would recompute?
fn cache_entry_live(interp: &Interp, c: &OoCallCache, typed_val: &Value, method_val: &Value) -> bool {
    c.stamp == interp.oo.mutation_ctr
        && c.typed.same_allocation(typed_val)
        && c.method.same_allocation(method_val)
        && interp.oo.interner.borrow().lookup(lookup_ns(interp)) == Some(c.ns)
}

/// Two-entry probe for the `my` dispatcher's set.
fn my_cache_hit(interp: &Interp, typed_val: &Value, method_val: &Value) -> Option<usize> {
    if let Some(c) = &interp.oo.my_cache[0] {
        if cache_entry_live(interp, c, typed_val, method_val) {
            return Some(0);
        }
    }
    if let Some(c) = &interp.oo.my_cache[1] {
        if cache_entry_live(interp, c, typed_val, method_val) {
            return Some(1);
        }
    }
    None
}

/// Build an entry for the current resolution (the caller only fills after
/// a miss, so no stale-match handling is needed).
fn cache_entry(
    interp: &Interp,
    typed_val: &Value,
    method_val: &Value,
    key_id: u32,
    method_id: u32,
    chain: &Rc<Vec<ChainEntry>>,
) -> OoCallCache {
    OoCallCache {
        ns: interp.oo.intern_name(lookup_ns(interp)),
        stamp: interp.oo.mutation_ctr,
        typed: typed_val.clone(),
        method: method_val.clone(),
        key: key_id,
        method_id,
        chain: Rc::clone(chain),
    }
}

/// Invoke `method` on `key`, or produce the unknown-method error.
///
/// The resolution chain comes from [`OoState::chain_memo`] — building it
/// walked every linearised class (C3 merge + per-class mixin lists) per
/// call, a third of the OO call bench.  A miss builds and backfills under
/// the live mutation stamp; empty chains memo too (the unknown-method
/// error path then skips the walk as well).
#[allow(clippy::too_many_arguments)]
fn invoke_method(
    interp: &mut Interp,
    key: &str,
    method: &str,
    method_val: &Value,
    call_args: &[Value],
    typed: &str,
    typed_val: &Value,
    include_private: bool,
) -> Result<Value> {
    // D-41⑤：对象级 hidden 的方法对外部调用视同未定义（my 私有调用
    // 不受限——tclsh unexport 只对外）。tclsh 实测（2026-11-15 p1/p2）：
    // hidden 方法调用仍**先进 filter**（filter 链可含对象级 hidden 的
    // 方法——filter 名在私有视图解析），filter 用尽才落 unknown 错误，
    // 故此处不再提前返回，交给链空兜底。
    let (chain0, method_id) = chain_for(interp, key, method, include_private);
    // D-41②：filter 前置进链——对象 filters 最先、类链 filter 按
    // linearize 序（最具体先），每个 filter 名在对象全链上解析取其
    // 最具体实现。filter 体内 `next` 顺着 (filter…→真实方法) 走，
    // 无 next 则其返回值即调用结果（tclsh probe: F + 空结果）。filter
    // 拦截**未知方法**调用（tclsh: filter 存在时 o whatever 也进
    // filter——D-41①② 交互）；链空且无 filter 才走 unknown 转调。
    // create/new/destroy 与私有调用不过滤。
    let chain = if !include_private
        && !matches!(method, "create" | "new" | "destroy" | "destructor" | "constructor")
    {
        // Fast gate: skip `linearize` completely when neither the receiver
        // nor any live class defines filters (the common case — zero allocs).
        let any_obj_filters = interp
            .oo
            .objects
            .get(key)
            .is_some_and(|o| !o.filters().is_empty());
        let mut flist: Vec<String> = Vec::new();
        if any_obj_filters || interp.oo.has_any_class_filter {
            if let Some(o) = interp.oo.objects.get(key) {
                flist.extend(o.filters().iter().cloned());
            }
            if interp.oo.has_any_class_filter {
                let chain_root = interp
                    .oo
                    .objects
                    .get(key)
                    .map(|o| interp.oo.name_of(o.class).to_string())
                    .unwrap_or_else(|| key.to_string());
                for c in linearize(interp, &chain_root) {
                    if let Some(cls) = interp.oo.classes.get(&c) {
                        for f in &cls.filters {
                            if !flist.contains(f) {
                                flist.push(f.clone());
                            }
                        }
                    }
                }
            }
        }
        if flist.is_empty() {
            chain0
        } else {
            let mut prepended: Vec<ChainEntry> = Vec::new();
            for f in flist.iter().rev() {
                // filter 方法名按**私有视图**解析（tclsh g5/g6：filter
                // +h 自身被 unexport 后照常拦截；p1：对象级 hidden 的
                // filter 同样生效）。
                let (fchain, _) = chain_for(interp, key, f, true);
                if let Some(entry) = fchain.first() {
                    prepended.push(entry.clone());
                }
            }
            if prepended.is_empty() {
                chain0
            } else {
                prepended.extend(chain0.iter().cloned());
                Rc::new(prepended)
            }
        }
    } else {
        chain0
    };
    if chain.is_empty() {
        // D-41①：未命中转调类的 `unknown` 方法（tclsh 语义——unknown
        // 收到 {原方法名 实参...}）；unknown 自身未命中才报
        // unknown-method 错误（此处不再二次转调，防递归）。
        let (uchain, umethod_id) = chain_for(interp, key, "unknown", include_private);
        if !uchain.is_empty() {
            let key_id = interp.oo.intern_name(key);
            let mut uargs: Vec<Value> = vec![Value::from_str(method)];
            uargs.extend_from_slice(call_args);
            return exec_chain_entry(
                interp,
                key_id,
                umethod_id,
                0,
                &uchain,
                &uargs,
                typed,
                typed_val,
                false,
            );
        }
        return Err(unknown_method_error(interp, key, typed, method, include_private));
    }
    let key_id = interp.oo.intern_name(key);
    if include_private {
        let idx = (interp.oo.my_cache_next & 1) as usize;
        interp.oo.my_cache_next = (idx as u8 + 1) & 1;
        let entry = cache_entry(interp, typed_val, method_val, key_id, method_id, &chain);
        interp.oo.my_cache[idx] = Some(entry);
    } else {
        let entry = cache_entry(interp, typed_val, method_val, key_id, method_id, &chain);
        interp.oo.obj_cache = Some(entry);
    }
    exec_chain_entry(interp, key_id, method_id, 0, &chain, call_args, typed, typed_val, true)
}

/// The memoised [`build_chain`] for this invocation context.  Nested maps
/// keyed by `NameId`(u32): a hit allocates nothing and holds no `Rc<str>`.
fn chain_for(
    interp: &mut Interp,
    key: &str,
    method: &str,
    include_private: bool,
) -> (Rc<Vec<ChainEntry>>, u32) {
    // Plain instances (no per-object methods, mixins, or hidden list)
    // share their class's instance-chain memo so N instances of class P
    // occupy one entry instead of N HashMaps + N linearize calls.
    let plain_class: Option<u32> = interp
        .oo
        .objects
        .get(key)
        .filter(|o| o.is_plain_dispatch())
        .map(|o| o.class);
    {
        let intern = interp.oo.interner.borrow();
        let outer_opt = plain_class.or_else(|| intern.lookup(key));
        let method_opt = intern.lookup(method);
        if let (Some(outer_id), Some(method_id)) = (outer_opt, method_opt) {
            let memo = match (plain_class.is_some(), include_private) {
                (true, true) => &interp.oo.class_chain_memo_priv,
                (true, false) => &interp.oo.class_chain_memo,
                (false, true) => &interp.oo.chain_memo_priv,
                (false, false) => &interp.oo.chain_memo,
            };
            if let Some((_, chain)) = memo
                .get(&outer_id)
                .and_then(|inner| inner.get(&method_id))
                .filter(|(s, _)| *s == interp.oo.mutation_ctr)
            {
                return (Rc::clone(chain), method_id);
            }
        }
    }
    let chain = Rc::new(build_chain(interp, key, method, include_private));
    let outer_id = plain_class.unwrap_or_else(|| interp.oo.intern_name(key));
    let method_id = interp.oo.intern_name(method);
    const CHAIN_MEMO_MAX: usize = 512;
    {
        let memo = match (plain_class.is_some(), include_private) {
            (true, true) => &mut interp.oo.class_chain_memo_priv,
            (true, false) => &mut interp.oo.class_chain_memo,
            (false, true) => &mut interp.oo.chain_memo_priv,
            (false, false) => &mut interp.oo.chain_memo,
        };
        if memo.len() >= CHAIN_MEMO_MAX {
            memo.clear();
        }
        const CHAIN_MEMO_INNER_MAX: usize = 64;
        let inner = memo.entry(outer_id).or_insert_with(FxMapK::default);
        if inner.len() >= CHAIN_MEMO_INNER_MAX {
            // A long-lived object can be called with unbounded distinct
            // method names (unknown-method probes memoise empty chains);
            // bound the per-object map as well as the outer one.
            inner.clear();
        }
        inner.insert(method_id, (interp.oo.mutation_ctr, Rc::clone(&chain)));
    }
    (chain, method_id)
}

// ── the object dispatcher ──────────────────────────────────────────────

extern "Rust" fn cmd_oo_object(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // Borrowed throughout: the typed name, the resolved key and the
    // method word never need to outlive this dispatch (the ActiveMethod
    // snapshot owns its copies).  The old form String-allocated the
    // typed name, the method name AND a Vec clone of the call args per
    // invocation — the dispatcher's entry tax.
    let typed = args[0].as_str();
    // Dispatcher cache (see [`OoCallCache`]): a stable typed word + method
    // word under the same namespace and live mutation stamp mean the
    // resolve and the chain memo would both hit — run the cached
    // resolution straight through.  `args.len() < 2` keeps falling into
    // the arity error below.
    if args.len() >= 2 {
        if let Some(c) = interp.oo.obj_cache.as_ref() {
            if cache_entry_live(interp, c, &args[0], &args[1]) {
                let (key_id, method_id, chain) = (c.key, c.method_id, Rc::clone(&c.chain));
                let r = exec_chain_entry(
                    interp,
                    key_id,
                    method_id,
                    0,
                    &chain,
                    &args[2..],
                    typed,
                    &args[0],
                    true,
                );
                return r;
            }
        }
    }
    let key = match resolve_object_key(interp, typed) {
        Some(k) => k,
        None => return Err(Error::invalid_command(typed)),
    };
    if args.len() < 2 {
        return Err(Error::wrong_args_with_usage(
            typed,
            2,
            args.len(),
            "method ?arg ...?",
        ));
    }
    let method = args[1].as_str();
    invoke_method(interp, key, method, &args[1], &args[2..], typed, &args[0], false)
}

// ── my / self / next ───────────────────────────────────────────────────

// ── 9.1 configurable properties ─────────────────────────────────────

fn collect_properties(interp: &Interp, obj_key: &str) -> Vec<PropertyDef> {
    let class_key = object_class_of(interp, obj_key);
    let mut out: Vec<PropertyDef> = Vec::new();
    for c in linearize(interp, &class_key) {
        if let Some(cl) = interp.oo.classes.get(&c) {
            for p in &cl.properties {
                out.retain(|q| q.name != p.name);
                out.push(p.clone());
            }
        }
    }
    if let Some(o) = interp.oo.objects.get(obj_key) {
        for p in o.properties() {
            out.retain(|q| q.name != p.name);
            out.push(p.clone());
        }
    }
    out
}

fn eval_property_script(interp: &mut Interp, script: &str, args: &[Value]) -> Result<Value> {
    let params = if args.is_empty() { Value::empty() } else { Value::from_str("value") };
    let lambda = Value::from_list(&[params, Value::from_str(script)]);
    let mut call = vec![Value::from_str("apply"), lambda];
    call.extend_from_slice(args);
    interp.dispatch_values(&call)
}

fn cfg_get(interp: &mut Interp, obj_key: &str, p: &PropertyDef) -> Result<Value> {
    let ns = object_ns_of(interp, obj_key);
    if let Some(getter_id) = p.getter {
        let getter = interp.oo.name_of(getter_id);
        let prev = core::mem::replace(&mut interp.current_namespace, Rc::from(ns));
        let r = eval_property_script(interp, getter, &[]);
        interp.current_namespace = prev;
        return r;
    }
    let key = format!("{}::{}", ns, p.name);
    interp
        .get_var(&key)
        .map(|v| v.clone())
        .map_err(|_| Error::Msg(format!("can't read \"{}\": no such variable", p.name)))
}

fn cfg_set(interp: &mut Interp, obj_key: &str, p: &PropertyDef, value: Value) -> Result<Value> {
    let ns = object_ns_of(interp, obj_key);
    if let Some(setter_id) = p.setter {
        let setter = interp.oo.name_of(setter_id);
        let prev = core::mem::replace(&mut interp.current_namespace, Rc::from(ns));
        let r = eval_property_script(interp, setter, &[value]);
        interp.current_namespace = prev;
        return r;
    }
    let key = format!("{}::{}", ns, p.name);
    interp.set_var(&key, value).map(|_| Value::empty())
}

fn cfg_resolve(props: &[PropertyDef], typed: &str) -> Result<PropertyDef> {
    let name = typed.strip_prefix('-').unwrap_or(typed);
    if let Some(p) = props.iter().find(|p| p.name == name) {
        return Ok(p.clone());
    }
    let hits: Vec<&PropertyDef> = props.iter().filter(|p| p.name.starts_with(name)).collect();
    match hits.len() {
        1 => Ok(hits[0].clone()),
        0 => {
            let mut names: Vec<String> = props.iter().map(|p| format!("-{}", p.name)).collect();
            names.sort();
            let menu = match names.len() {
                0 => String::new(),
                1 => names[0].clone(),
                2 => format!("{} or {}", names[0], names[1]),
                _ => format!(
                    "{} or {}",
                    names[..names.len() - 1].join(", "),
                    names[names.len() - 1]
                ),
            };
            Err(Error::Msg(format!(
                "bad property \"-{}\": must be {}",
                name, menu
            )))
        }
        _ => Err(Error::Msg(format!("ambiguous property \"{}\"", name))),
    }
}

fn cmd_configure(
    interp: &mut Interp,
    obj_key: &str,
    args: &[Value],
    _typed: &str,
) -> Result<Value> {
    let props = collect_properties(interp, obj_key);
    if args.is_empty() {
        let mut readable: Vec<&PropertyDef> =
            props.iter().filter(|p| p.kind != PropKind::Writable).collect();
        readable.sort_by(|a, b| a.name.cmp(&b.name));
        let mut out: Vec<Value> = Vec::new();
        for p in readable {
            out.push(Value::from_str(&format!("-{}", p.name)));
            out.push(cfg_get(interp, obj_key, p)?);
        }
        return Ok(Value::from_list(&out));
    }
    if args.len() == 1 {
        let p = cfg_resolve(&props, args[0].as_str())?;
        if p.kind == PropKind::Writable {
            return Err(Error::Msg(format!(
                "bad property \"-{}\": must be readable",
                p.name
            )));
        }
        return cfg_get(interp, obj_key, &p);
    }
    if args.len() % 2 != 0 {
        return Err(Error::wrong_args_with_usage(
            "configure",
            2,
            args.len() + 1,
            "?-prop? ?-prop value ...?",
        ));
    }
    let mut i = 0;
    while i < args.len() {
        let p = cfg_resolve(&props, args[i].as_str())?;
        if p.kind == PropKind::Readable {
            return Err(Error::Msg(format!(
                "bad property \"-{}\": must be writable",
                p.name
            )));
        }
        cfg_set(interp, obj_key, &p, args[i + 1].clone())?;
        i += 2;
    }
    Ok(Value::empty())
}

/// `::oo::Helpers::classvariable` (and its per-object hidden spelling):
/// link names to the namespace of the class that defined the running
/// method (all instances share it).  Object-defined methods link to the
/// object namespace, matching the doc's namespace-upvar equivalence.
extern "Rust" fn cmd_oo_classvariable(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let (owner, obj_id) = match interp.oo.active.last() {
        Some(a) => (
            a.chain.get(a.index).map(|e| e.owner),
            Some(a.obj),
        ),
        None => (None, None),
    };
    let ns = match owner {
        Some(Owner::Class(cid)) => interp
            .oo
            .classes
            .get(interp.oo.name_of(cid))
            .map(|x| Rc::from(interp.oo.name_of(x.ns))),
        Some(Owner::Object) => obj_id
            .and_then(|id| interp.oo.objects.get(interp.oo.name_of(id)).map(|x| Rc::from(interp.oo.name_of(x.ns)))),
        None => None,
    };
    let ns = ns.ok_or_else(|| Error::Msg("classvariable: no active method".to_string()))?;
    let prev = std::mem::replace(&mut interp.current_namespace, ns);
    let r = super::namespace::cmd_variable(interp, args);
    interp.current_namespace = prev;
    r
}

extern "Rust" fn cmd_oo_my(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // Borrowed throughout (see cmd_oo_object).
    let typed = args[0].as_str();
    // Dispatcher cache, `my` slot: the typed word ("my"), the method word,
    // the namespace and the stamp pin the resolution (`qualify` + the
    // `my_commands` probe) and the chain.
    if args.len() >= 2 {
        if let Some(i) = my_cache_hit(interp, &args[0], &args[1]) {
            let (key_id, method_id, chain) = {
                let c = interp.oo.my_cache[i].as_ref().unwrap();
                (c.key, c.method_id, Rc::clone(&c.chain))
            };
            return exec_chain_entry(
                interp,
                key_id,
                method_id,
                0,
                &chain,
                &args[2..],
                typed,
                &args[0],
                true,
            );
        }
    }
    // Which `my` is at hand is a question of the word and the namespace
    // it is looked up in, and nothing else: in tclsh `::oo::ObjN::my` is an
    // ordinary command of the object's namespace — a qualified word names
    // it from anywhere (a method of another object, a plain proc, the top
    // level), a bare `my` only where that namespace is the current one
    // (`namespace eval` into it included).  There is no test on the frame
    // stack to add: a guard on the innermost frame rejected every
    // qualified use, and with it `tailcall my …`, whose command runs once
    // the method's frame is gone but is looked up in the frame's namespace.
    let cmd_key = qualify(lookup_ns(interp), typed);
    let owned_key: String;
    let key: &str = if let Some(k) = interp.oo.my_commands.get(&cmd_key) {
        owned_key = k.clone();
        &owned_key
    } else if let Some(k) = interp.oo.resolve_virtual_my_owner(&cmd_key) {
        k
    } else if let Some(k) = interp.oo.my_commands.get(typed) {
        owned_key = k.clone();
        &owned_key
    } else {
        return Err(Error::invalid_command(typed));
    };
    if args.len() < 2 {
        return Err(Error::wrong_args_with_usage("my", 2, args.len(), "method ?arg ...?"));
    }
    let method = args[1].as_str();
    invoke_method(interp, key, method, &args[1], &args[2..], typed, &args[0], true)
}

const SELF_SUBCMDS: &[&str] = &[
    "call", "caller", "class", "filter", "method", "namespace", "next", "object", "target",
];

fn resolve_sub<'a>(word: &str, list: &[&'a str]) -> Option<&'a str> {
    for item in list {
        if *item == word {
            return Some(item);
        }
    }
    let mut hits: Vec<&'a str> = list.iter().filter(|i| i.starts_with(word)).copied().collect();
    if hits.len() == 1 {
        return hits.pop();
    }
    None
}

fn chain_desc(interp: &Interp, entry: &ChainEntry, method: &str) -> Value {
    let owner = match entry.owner {
        Owner::Object => "",
        Owner::Class(cid) => interp.oo.name_of(cid),
    };
    Value::from_list(&[
        Value::from_str("method"),
        Value::from_str(method),
        Value::from_str(owner),
        Value::from_str("method"),
    ])
}

extern "Rust" fn cmd_oo_self(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        // `self` with no arguments is the object's fully-qualified name —
        // the same value `self object` yields (tclsh 8.6.17).
        return match top_active(interp) {
            Some(a) => Ok(Value::from_str(interp.oo.name_of(a.obj))),
            None => Err(context_required(interp, "self")),
        };
    }
    let word = args[1].as_str();
    // Every self subcommand rejects extra arguments with tclsh's generic
    // usage (even `self next x`); `self` and `self <sub>` are the only
    // accepted shapes.
    if args.len() > 2 {
        return Err(Error::wrong_args_with_usage(
            "self", 2, args.len(), "subcommand",
        ));
    }
    let sub = match resolve_sub(word, SELF_SUBCMDS) {
        Some(s) => s,
        None => {
            return Err(Error::runtime(
                format!(
                    "bad subcommand \"{}\": must be {}",
                    word,
                    render_or_list_oxford(&SELF_SUBCMDS.iter().map(|s| s.to_string()).collect::<Vec<_>>())
                ),
                ErrorCode::Generic,
            ))
        }
    };
    let act = match top_active(interp) {
        Some(a) => a,
        None => return Err(context_required(interp, "self")),
    };
    let obj_name = interp.oo.name_of(act.obj);
    let method_name = interp.oo.name_of(act.method);
    match sub {
        "object" => Ok(Value::from_str(obj_name)),
        "class" => Ok(Value::from_str(&object_class_of(interp, obj_name))),
        "namespace" => Ok(Value::from_str(object_ns_of(interp, obj_name))),
        "method" => Ok(Value::from_str(method_name)),
        "call" => {
            // tclsh 形状（D-43⑥ 深链实测）：{全链描述符列表 当前索引}
            // ——描述符覆盖整条调用链（B 的链含 A 的条目）。
            let descs: Vec<Value> = act
                .chain
                .iter()
                .map(|e| chain_desc(interp, e, method_name))
                .collect();
            Ok(Value::from_list(&[
                Value::from_list(&descs),
                Value::from_int(act.index as i64),
            ]))
        }
        "next" => {
            // tclsh 形状（实测）：仅**紧邻下一实现**一对 {定义类 方法}——
            // 平铺两元素（Cc→B→A 链上只报 ::B m，不含更远）。
            let mut items: Vec<Value> = Vec::new();
            if let Some(e) = act.chain.get(act.index + 1) {
                let owner = match e.owner {
                    Owner::Object => "",
                    Owner::Class(cid) => interp.oo.name_of(cid),
                };
                items.push(Value::from_str(owner));
                items.push(Value::from_str(method_name));
            }
            Ok(Value::from_list(&items))
        }
        "filter" | "target" => Err(Error::Msg("not inside a filtering context".to_string())),
        "caller" => Err(Error::Msg("caller is not an object".to_string())),
        _ => Err(Error::invalid_command("self")),
    }
}

fn object_class_of(interp: &Interp, key: &str) -> String {
    if let Some(o) = interp.oo.objects.get(key) {
        return interp.oo.name_of(o.class).to_string();
    }
    if interp.oo.classes.contains_key(key) {
        return "::oo::class".to_string();
    }
    String::new()
}

extern "Rust" fn cmd_oo_next(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let act = match top_active(interp) {
        Some(a) => a,
        None => return Err(context_required(interp, "next")),
    };
    let next_index = act.index + 1;
    if next_index >= act.chain.len() {
        // D-40⑤：用尽消息按方法名（tclsh：析构器/构造器各有其文）。
        // D-3：next 自身的分派失败 → INNER 记为 tclooNext（tclsh 实测）。
        set_tcloo_next_inner(interp);
        return Err(Error::Msg(
            match interp.oo.name_of(act.method) {
                "destructor" => "no next destructor implementation",
                "constructor" => "no next constructor implementation",
                _ => "no next method implementation",
            }
            .to_string(),
        ));
    }
    // D-40④：`next` 无参 = 以无参调下一实现（tclsh 8.6 不重转发当前
    // 实参）；显式实参照转。
    let call_args: Vec<Value> = if args.len() > 1 {
        args[1..].to_vec()
    } else {
        Vec::new()
    };
    // D-40⑤ 精化：下一实现的 level0 = `next <args>`（tclsh 形状）——
    // 借 frame_level0_args 一次性覆写通道（apply 同款）。
    let mut l0 = vec![Value::from_str("next")];
    l0.extend(args[1..].iter().cloned());
    interp.frame_level0_args = Some(l0);
    // D-3：下一实现帧的 usage 词是 `next`，且合成方法名参数不进
    // usage（tclsh：`wrong # args: should be "next x"`）——不再从
    // level0 首词取对象名（next 帧的 level0 首词就是 "next"）。
    interp.frame_next_call = true;
    let typed = "next";
    let r = exec_chain_entry(
        interp,
        act.obj,
        act.method,
        next_index,
        &act.chain,
        &call_args,
        typed,
        &Value::from_str(typed),
        false,
    );
    // D-3：next 目标的**分派/绑定失败**（无下一实现、目标 arity 错）
    // 只留 INNER=tclooNext（CALL 条目由外层日志事件按帧追加）；
    // 目标方法体出错则 INNER 已由体内事件给出，不动。
    if let Err(e) = &r {
        if interp.err_is_error(e) && !interp.err_call_body {
            set_tcloo_next_inner(interp);
        }
    }
    r
}

/// `::oo::Helpers::nextto className ?arg ...?` — 以**指定类**的实现为
/// 下一站调用当前方法（nx1/nx3：N2+[nextto N1] → N1.m 以**显式实参**
/// 调用，无实参即空参——与 next 一样不重转发）。元数错误按 tclsh
/// nt1 形：`wrong # args: should be "nextto N1"`（usage 词 = `nextto`
/// + 给定的类名实参）。
extern "Rust" fn cmd_oo_nextto(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 2 {
        // tclsh 元数文案分形：0 参 → `nextto class ?arg...?`（oo22 nt1）；
        // ≥2 参 → usage 词带给定类名 `nextto N1`（早批 nt1 探针）。
        if args.len() < 2 {
            return Err(Error::Msg(
                "wrong # args: should be \"nextto class ?arg...?\"".to_string(),
            ));
        }
        return Err(Error::Msg(format!(
            "wrong # args: should be \"nextto {}\"",
            args[1].as_str()
        )));
    }
    let act = match top_active(interp) {
        Some(a) => a,
        None => return Err(context_required(interp, "nextto")),
    };
    // 目标类按对象键解析（tclsh nt2/nt3：语境外的 nextto 不可见——
    // 本命令仅在对象 ns path 上，方法体内可达）。
    let typed = args[1].as_str();
    let target = resolve_object_key(interp, typed)
        .ok_or_else(|| does_not_refer!(interp, true, typed))?;
    // 从当前实现的下一站起，找 owner == 目标类的首个链条目。
    let target_id = interp.oo.intern_name(target);
    let start = act.index + 1;
    let hit = act.chain[start..]
        .iter()
        .position(|e| e.owner == Owner::Class(target_id))
        .map(|p| start + p);
    let next_index = match hit {
        Some(i) => i,
        None => {
            set_tcloo_next_inner(interp);
            return Err(Error::Msg(
                match interp.oo.name_of(act.method) {
                    "destructor" => "no next destructor implementation",
                    "constructor" => "no next constructor implementation",
                    _ => "no next method implementation",
                }
                .to_string(),
            ));
        }
    };
    let call_args: Vec<Value> = if args.len() > 2 {
        args[2..].to_vec()
    } else {
        Vec::new()
    };
    let mut l0 = vec![Value::from_str("next")];
    l0.extend(args[2..].iter().cloned());
    interp.frame_level0_args = Some(l0);
    interp.frame_next_call = true;
    let typed_word = "next";
    let r = exec_chain_entry(
        interp,
        act.obj,
        act.method,
        next_index,
        &act.chain,
        &call_args,
        typed_word,
        &Value::from_str(typed_word),
        false,
    );
    if let Err(e) = &r {
        if interp.err_is_error(e) && !interp.err_call_body {
            set_tcloo_next_inner(interp);
        }
    }
    r
}

/// `next`, `nextto` or `self` with no method around it (tclsh's
/// `TclOOGetCallContext` finding none): the error names the command and
/// raises `TCL OO CONTEXT_REQUIRED`.  A `tailcall` to one of them lands
/// here — the tailcalled command runs once the method's frame is gone — as
/// does a plain `::oo::Helpers::next` at the top level.
fn context_required(interp: &mut Interp, cmd: &str) -> Error {
    super::list::set_error_code(interp, "TCL OO CONTEXT_REQUIRED");
    Error::Msg(format!("{cmd} may only be called from inside a method"))
}

/// next 自身分派失败时的 INNER（tclsh 的内部命令名，实测原样单词）。
fn set_tcloo_next_inner(interp: &mut Interp) {
    interp.err_pending_inner = Some("tclooNext".to_string());
    interp.err_call_body = false;
}

// ── create / new / destroy builtins ────────────────────────────────────

fn next_ns(interp: &mut Interp) -> (u32, &'static str) {
    interp.oo.next_obj_id += 1;
    let id = interp.oo.next_obj_id;
    let mut buf = [0u8; 40];
    let prefix = b"::oo::Obj";
    buf[..9].copy_from_slice(prefix);
    let mut digits = [0u8; 20];
    let mut n = id;
    let mut dlen = 0;
    loop {
        digits[dlen] = b'0' + (n % 10) as u8;
        dlen += 1;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    for i in 0..dlen {
        buf[9 + i] = digits[dlen - 1 - i];
    }
    let s = core::str::from_utf8(&buf[..9 + dlen]).unwrap();
    let nid = interp.oo.intern_name(s);
    (nid, interp.oo.name_of(nid))
}

/// Remove everything a create/new (or destroy) attached for `key`.
fn detach_object(interp: &mut Interp, key: &str, ns: &str, keep_ns: bool) {
    let was_class = interp.oo.classes.contains_key(key);
    super::super::vm_exec::note_tier1_mutation(interp, key);
    interp.note_cmd_mutation();
    // Release the destroyed object/class's chains and method bodies now,
    // not at the next dispatch: the single-slot dispatcher caches and the
    // chain memos otherwise pin MethodDefs (body Rc<str>, proc_memo,
    // head_cache Values) of a dead object.  Destroying a class also
    // invalidates chains of its subclasses/instances, so clear both maps.
    interp.oo.obj_cache = None;
    interp.oo.my_cache = [None, None];
    if was_class {
        interp.oo.chain_memo.clear();
        interp.oo.chain_memo_priv.clear();
        interp.oo.class_chain_memo.clear();
        interp.oo.class_chain_memo_priv.clear();
    } else if let Some(kid) = interp.oo.interner.borrow().lookup(key) {
        interp.oo.chain_memo.remove(&kid);
        interp.oo.chain_memo_priv.remove(&kid);
    }
    interp.oo.key_memo.borrow_mut().clear();
    interp.commands.remove(key);
    if parent_of(key) == "::" {
        let bare = key.trim_start_matches(':');
        interp.commands.remove(bare);
    }
    if let Some(nid) = interp.oo.interner.borrow().lookup(ns) {
        interp.oo.ns_to_owner.remove(&nid);
        interp.oo.my_detached.remove(&nid);
    }
    // Sweep any materialised/renamed `my` commands owned by `key`
    // (oo-1.20).  In the common case where `my` was never renamed,
    // `my_commands` is empty and this does zero work.
    if !interp.oo.my_commands.is_empty() {
        let owned: Vec<String> = interp
            .oo
            .my_commands
            .iter()
            .filter(|(_, owner)| owner.as_str() == key)
            .map(|(k, _)| k.clone())
            .collect();
        for k in owned {
            interp.oo.my_commands.remove(&k);
            interp.commands.remove(&k);
            if let Some(bare) = k.strip_prefix("::") {
                if !bare.contains("::") {
                    interp.commands.remove(bare);
                }
            }
        }
    }
    if interp.oo.has_renamed_my {
        let orphans: Vec<String> = interp
            .commands
            .iter()
            .filter(|(k, f)| {
                let is_oo = **f as usize == cmd_oo_my as *const () as usize
                    || **f as usize == cmd_oo_self as *const () as usize
                    || **f as usize == cmd_oo_next as *const () as usize
                    || **f as usize == cmd_oo_nextto as *const () as usize;
                is_oo && !k.starts_with("::oo::Helpers::") && !interp.oo.my_commands.contains_key(*k)
            })
            .map(|(k, _)| k.clone())
            .collect();
        for k in orphans {
            interp.commands.remove(&k);
        }
    }
    if let Some(d) = interp.oo.classes.get(key).and_then(|c| c.delegate_id) {
        interp.oo.delegate_nss.remove(&d);
    }
    interp.oo.objects.remove(key);
    interp.oo.classes.remove(key);
    bump_mutation_stamp(interp);
    { let intern = Rc::clone(&interp.oo.interner); interp.oo.creation_order.retain(|k| intern.borrow().name(*k) != key); }
    // Namespace-scoped storage.  A running method's `variable` links into
    // this namespace keep their value as a seeded local copy (tclsh: the
    // linked Var is refcounted — the destroy purge must not strand the
    // frame's reads).
    let var_prefix = format!("{}::", ns.trim_start_matches(':'));
    interp.materialize_frame_links(&var_prefix);
    // D1 步骤 1：purge 经 global_purge_prefix（arena 枚举 + 逐键双删，
    // 数组位/元素计数随键清理；arrays_env_only 随 unmark 重算——与旧
    // 逐键重算同终值）。
    interp.global_purge_prefix(&var_prefix);
    if !keep_ns {
        interp.namespaces.remove(ns);
    }
}

/// Register a freshly created object/class in every table.  A global-scope
/// object also gets its bare key (`::foo` is callable as `foo` from the
/// global namespace — tclsh command lookup reaches `::name` unqualified).
///
/// Per-instance `::oo::ObjN` namespaces are lazy (materialised on first
/// namespace mutation / eval / variable / delete), and `my` + `::oo::Helpers`
/// (`self`/`next`/`nextto`/`classvariable`) resolve virtually without
/// eager per-instance command-table entries.
fn attach_object(interp: &mut Interp, key: &str, ns: &str, bump_cmd_gen: bool) {
    super::super::vm_exec::note_tier1_mutation(interp, key);
    if bump_cmd_gen {
        interp.note_cmd_mutation();
    }
    if interp.commands.insert(key.to_string(), cmd_oo_object).is_none() {
        interp.note_new_command(key);
    }
    if parent_of(key) == "::" {
        let bare = key.trim_start_matches(':');
        if interp.commands.insert(bare.to_string(), cmd_oo_object).is_none() {
            interp.note_new_command(bare);
        }
    }
    if key != ns {
        let nid = interp.oo.intern_name(ns);
        let kid = interp.oo.intern_name(key);
        interp.oo.ns_to_owner.insert(nid, kid);
    }
    // `::oo::ObjN` namespaces are lazily materialised on demand; custom
    // target namespaces (e.g. `oo::copy src dst ::custom::ns`) still
    // ensure their ancestor chain eagerly.
    if !ns.starts_with("::oo::Obj") {
        interp.ensure_ns_path(ns);
    }
    let kid = interp.oo.intern_name(key.as_ref());
    interp.oo.creation_order.push(kid);
}

/// Create the namespace path of a qualified object command's parent
/// (`::one::two::three` → ensures ::one and ::one::two; tclsh auto-creates
/// them for oo::object create / oo::copy).
fn ensure_parent_namespaces(interp: &mut Interp, full: &str) {
    if let Some((parent, _)) = full.rsplit_once("::") {
        if !parent.is_empty() {
            interp.ensure_ns_path(parent);
        }
    }
}

fn oo_create(interp: &mut Interp, class_key: &str, rest: &[Value], typed: &str) -> Result<Value> {
    let class_str: &str = class_key;
    // D-41④：元类判定 = 类链含 ::oo::class（用户元类 K{superclass
    // oo::class} 的 create 定义脚本照常求值；::oo::class 自身线性化
    // 含自身，天然为真）。
    let is_meta = class_str == "::oo::class"
        || chain_contains(interp, class_str, "::oo::class");
    if let Some(c) = interp.oo.classes.get(class_str) {
        if c.abstract_class {
            return Err(Error::Msg(
                "unknown method \"create\": must be destroy".to_string(),
            ));
        }
        if c.singleton_class {
            return Err(Error::Msg(
                "unknown method \"create\": must be destroy or new".to_string(),
            ));
        }
    }
    if rest.is_empty() {
        // tclsh names the create form identically for ordinary and meta
        // classes (`objectName ?arg ...?`), never `?definitionScript?`.
        return Err(Error::wrong_args_with_usage(typed, 2, 2, "create objectName ?arg ...?"));
    }
    let name_typed = rest[0].as_str().to_string();
    let canonical = qualify(&interp.current_namespace, &name_typed);
    ensure_parent_namespaces(interp, &canonical);
    if command_exists_any(interp, &canonical) {
        // tclsh raises this one with its own code (TclOOCreateObject).
        super::list::set_error_code(interp, "TCL OO OVERWRITE_OBJECT");
        return Err(Error::Msg(format!(
            "can't create object \"{}\": command already exists with that name",
            name_typed
        )));
    }
    let (ns_id, ns) = next_ns(interp);
    let epoch = interp.oo.next_obj_id;
    if is_meta {
        // Tcl 9.1 gives every class a hidden `::delegate` object (visible as
        // `info class instances oo::class`), which burns one anonymous
        // object-number slot at class-creation time.  rtcl has no delegate,
        // but must still consume the number so later `::oo::ObjN` names
        // line up with tclsh (oo-deep D-43).
        interp.oo.next_obj_id += 1;
        let delegate_id = interp.oo.next_obj_id as u32;
        interp.oo.delegate_nss.insert(delegate_id);
        let configurable = class_str == "::oo::configurable";
        let mut methods = Vec::new();
        if configurable {
            methods.push(("configure".to_string(), builtin_method(interp, "configure")));
        }
        interp.oo.classes.insert(
            canonical.clone(),
            OoClass {
                ns: ns_id,
                epoch,
                superclasses: vec!["::oo::object".to_string()],
                abstract_class: class_str == "::oo::abstract",
                singleton_class: class_str == "::oo::singleton",
                configurable,
                methods,
                delegate_id: Some(delegate_id),
                ..Default::default()
            },
        );
    } else {
        interp.oo.objects.insert(
            canonical.as_str(),
            OoObject::new(ns_id, epoch, interp.oo.intern_name(class_str)),
        );
    }
    bump_mutation_stamp(interp);
    attach_object(interp, &canonical, ns, true);

    // Definition script (metaclass create only).
    if is_meta && rest.len() > 1 {
        if rest.len() > 2 {
            let e = Error::wrong_args_with_usage(
                typed,
                2,
                2 + rest.len(),
                format!("create {} ?definitionScript?", name_typed),
            );
            detach_object(interp, &canonical, ns, false);
            return Err(e);
        }
        let script = rest[1].as_str().to_string();
        if let Err(e) = run_define_script(interp, DefineTarget::Class(canonical.clone()), &script, "class") {
            detach_object(interp, &canonical, ns, false);
            return Err(e);
        }
    }

    // Constructor.  D-40②③：沿链找最具体的构造器（子类无 ctor 时继承
    // 链上的——create 参数不再静默丢弃），其 variable 链接到**定义该
    // 构造器的类**（memoised_proc_def 的 owner 路径），`next` 与普通
    // 方法同机制。
    if !is_meta {
        if let Some(chain) = ctor_chain(interp, class_str) {
            let key_id = interp.oo.intern_name(&canonical);
            let method_id = interp.oo.intern_name("constructor");
            let typed_val = Value::from_str(&name_typed);
            let call_args: Vec<Value> = rest[1..].to_vec();
            // tclsh 构造器帧的 level0 = **类命令调用词**（实测
            // `CC create xyz 5`），CALL 条目同源。
            {
                let mut l0 = vec![Value::from_str(typed), Value::from_str("create")];
                l0.extend(rest.iter().cloned());
                interp.frame_level0_args = Some(l0);
            }
            let r = exec_chain_entry(
                interp,
                key_id,
                method_id,
                0,
                &chain,
                &call_args,
                &name_typed,
                &typed_val,
                false,
            );
            if let Err(e) = r {
                detach_object(interp, &canonical, ns, false);
                // 残差①：create 的链首构造器 arity 错误以 create 调用词
                // 渲染（tclsh：`should be "B create bb y z"`——类词 +
                // create + 实例词 + 谱，逐词 list 引号；内部
                // `"bb constructor y z"` 形不出 create）。同 new 的重写
                // 纪律：仅 wrong-args 形。旧消息头词 = 实例调用词（
                // call_proc 的 proc_name = name_typed）。
                if let Some(msg) = ctor_arity_rewrite(
                    interp,
                    e.to_string(),
                    &chain,
                    &name_typed,
                    typed,
                    &["create", name_typed.as_str()],
                ) {
                    return Err(Error::Msg(msg));
                }
                return Err(e);
            }
        }
    }
    Ok(Value::from_str(&canonical))
}

fn oo_new(interp: &mut Interp, class_key: &str, rest: &[Value], typed: &str) -> Result<Value> {
    let class_str: &str = class_key;
    // D-41③：oo::class 自身只有 create/destroy——`oo::class new` 会
    // 造出非类对象（info object isa class = 0 的坏实例），tclsh 拒绝。
    if class_str == "::oo::class" {
        return Err(Error::Msg(
            "unknown method \"new\": must be create or destroy".to_string(),
        ));
    }
    // 9.1 abstract/singleton class semantics.
    let (is_abstract, is_singleton, existing) = match interp.oo.classes.get(class_str) {
        Some(c) => (c.abstract_class, c.singleton_class, c.singleton_instance.clone()),
        None => (false, false, None),
    };
    if is_abstract {
        return Err(Error::Msg(
            "unknown method \"new\": must be destroy".to_string(),
        ));
    }
    if let Some(inst) = existing {
        return Ok(Value::from_str(&inst));
    }
    let (ns_id, ns) = next_ns(interp);
    let epoch = interp.oo.next_obj_id;
    // Anonymous `::oo::ObjN` cannot shadow any existing command unless
    // `::oo::ObjN` or bare `ObjN` already existed — skip bumping
    // `cmd_generation` and `mutation_ctr` so `[P new]` loops keep
    // `obj_cache`, `ctor_memo`, `class_chain_memo`, and `cmd_sites` hot.
    let tail = &ns[6..]; // "ObjN"
    let need_cmd_gen_bump = interp.commands.contains_key(ns)
        || interp.procs.contains_key(ns)
        || interp.ensembles.contains_key(ns)
        || interp.import_aliases.contains_key(ns)
        || interp.commands.contains_key(tail)
        || interp.procs.contains_key(tail)
        || interp.ensembles.contains_key(tail)
        || interp.import_aliases.contains_key(tail);
    interp.oo.objects.insert(
        ns,
        OoObject::new(ns_id, epoch, interp.oo.intern_name(class_str)),
    );
    // Invalidate `key_memo` for `::oo` only if anything was cached under it.
    if let Some(oo_ns_id) = interp.oo.interner.borrow().lookup("::oo") {
        if interp.oo.key_memo.borrow().contains_key(&oo_ns_id) {
            interp.oo.key_memo.borrow_mut().remove(&oo_ns_id);
        }
    }
    attach_object(interp, ns, ns, need_cmd_gen_bump);

    // D-40②③：与 oo_create 同——链上最具体构造器 + owner 变量链接。
    if let Some(chain) = ctor_chain(interp, class_str) {
        let method_id = interp.oo.intern_name("constructor");
        let typed_val = Value::from_str(ns);
        let call_args: Vec<Value> = rest.to_vec();
        // tclsh 构造器帧的 level0 = 类命令调用词（`FF new 5`）。
        {
            let mut l0 = vec![Value::from_str(typed), Value::from_str("new")];
            l0.extend(rest.iter().cloned());
            interp.frame_level0_args = Some(l0);
        }
        let r = exec_chain_entry(
            interp,
            ns_id,
            method_id,
            0,
            &chain,
            &call_args,
            ns,
            &typed_val,
            false,
        );
        if let Err(e) = r {
            detach_object(interp, ns, ns, false);
            // 错误面三修③：链首构造器的 arity 错误以类命令调用词渲染
            // （tclsh：`wrong # args: should be "CC new x"`——内部
            // `::oo::ObjN constructor x` 形不出 `new`）。仅重写
            // wrong-args 形（EC TCL WRONGARGS + 消息恰为链首构造器的
            // arity 谱）；构造器体内的真实错误原样传播。
            if let Some(msg) =
                ctor_arity_rewrite(interp, e.to_string(), &chain, ns, typed, &["new"])
            {
                return Err(Error::Msg(msg));
            }
            return Err(e);
        }
    }
    if is_singleton {
        if let Some(c) = interp.oo.classes.get_mut(class_str) {
            c.singleton_instance = Some(ns.to_string());
        }
    }
    Ok(Value::from_str(ns))
}

/// `new`/`create` 的构造器 arity 错误重写（错误面三修③ + 残差①）：
/// 识别"链首构造器的 wrong-args"——errorCode = `TCL WRONGARGS` 且消息
/// 恰为该构造器帧的 arity 谱 `<调用头词> constructor <spec>`（call.rs
/// `proc_arity_error` 对合成方法帧的渲染；头词 new = 对象 ns，create =
/// 实例调用词）——重写为调用词形 `wrong # args: should be "<typed>
/// <mid...> <spec>"`（mid = ["new"] 或 ["create", 实例词]；逐词 list
/// 引号——oracle：`BB create {bb cc} y z`）。spec 逐参保序渲染：默认
/// 参 `?p?`、尾收集参 `?arg ...?`、必选参裸名；全空构造器谱为空（消
/// 息无尾空格，oracle：`should be "EC new"` / `should be "EC3 create
/// ee"`）。其他错误（`next` 调起的上游构造器 arity——消息以 `next`
/// 起头不匹配；构造器体内真实错误——EC 非 WRONGARGS 或谱不匹配）返
/// 回 None 原样传播。`chain` 非空（ctor_chain 只在有链时进 Err 臂）。
fn ctor_arity_rewrite(
    interp: &Interp,
    msg: String,
    chain: &Rc<Vec<ChainEntry>>,
    old_head: &str,
    typed: &str,
    mid: &[&str],
) -> Option<String> {
    if interp.global_get("errorCode").map(|v| v.as_str()) != Some("TCL WRONGARGS") {
        return None;
    }
    let head = chain.first()?;
    let has_args = head.def.params.last().map(|(p, _)| p.as_str()) == Some("args");
    // 链首构造器帧的旧 arity 消息：合成方法 proc 的 params[0] 是方法词
    // "constructor"（method_proc_def），def.params 是其后的形参谱——
    // 渲染同 `proc_arity_error`（名字词 list 引号，逐参 ?p?/?arg ...?）。
    let mut old = format!(
        "wrong # args: should be \"{} constructor",
        crate::value::tcl_quote(old_head)
    );
    let mut spec: Vec<String> = Vec::new();
    for (i, (p, d)) in head.def.params.iter().enumerate() {
        let word = if has_args && i == head.def.params.len() - 1 {
            "?arg ...?".to_string()
        } else if d.is_some() {
            format!("?{p}?")
        } else {
            p.clone()
        };
        old.push(' ');
        old.push_str(&word);
        spec.push(word);
    }
    old.push('"');
    if msg != old {
        return None;
    }
    // 新消息 = 调用词列表（类词 + mid 词 + 谱）逐词 list 引号后空格连接
    // （tclsh 的 objv 词表重建——`BB create {bb cc} y z` 形）。
    let mut parts: Vec<String> = vec![crate::value::tcl_quote(typed)];
    parts.extend(mid.iter().map(|w| crate::value::tcl_quote(w)));
    parts.extend(spec);
    Some(format!(
        "wrong # args: should be \"{}\"",
        parts.join(" ")
    ))
}

/// Constructor chain: classes in linearisation order that define one.
/// Memoised per class under `mutation_ctr` (see
/// [`OoState::ctor_memo`]) — the common no-constructor shape skips both
/// the linearize and the table walk on every `new` with zero allocations.
fn ctor_chain(interp: &mut Interp, class_key: &str) -> Option<Rc<Vec<ChainEntry>>> {
    if let Some(cid) = interp.oo.interner.borrow().lookup(class_key) {
        if let Some((stamp, chain)) = interp.oo.ctor_memo.get(&cid) {
            if *stamp == interp.oo.mutation_ctr {
                return chain.as_ref().map(Rc::clone);
            }
        }
    }
    let mut out = Vec::new();
    for c in linearize(interp, class_key) {
        if let Some(cls) = interp.oo.classes.get(&c) {
            if let Some(def) = &cls.constructor {
                out.push(ChainEntry {
                    vars: Some(Rc::clone(&cls.variables)),
                    owner: Owner::Class(interp.oo.intern_name(&c)),
                    def: def.clone(),
                });
            }
        }
    }
    let entry = if out.is_empty() {
        None
    } else {
        Some(Rc::new(out))
    };
    let cid = interp.oo.intern_name(class_key);
    const CTOR_MEMO_MAX: usize = 1024;
    if interp.oo.ctor_memo.len() >= CTOR_MEMO_MAX && !interp.oo.ctor_memo.contains_key(&cid)
    {
        interp.oo.ctor_memo.clear();
    }
    interp
        .oo
        .ctor_memo
        .insert(cid, (interp.oo.mutation_ctr, entry.clone()));
    entry
}

/// `oo::define`/`oo::objdefine` word 改变类/对象形状后使 memo 失效。
/// 单点覆盖所有结构面（method/constructor/destructor/filter/mixin/
/// superclass/variable），比逐点登记遗漏面小。
fn invalidate_class_shape_memo(interp: &mut Interp) {
    interp.oo.ctor_memo.clear();
}

/// 结构变异戳 + 依赖 memo 的一致性失效（ctor_memo + has_any_class_filter）。
/// 所有 `mutation_ctr` 提升点统一经此——一处漏记即过期链服务，集中单点消除。
fn bump_mutation_stamp(interp: &mut Interp) {
    interp.oo.mutation_ctr += 1;
    invalidate_class_shape_memo(interp);
    interp.oo.has_any_class_filter = interp.oo.classes.values().any(|c| !c.filters.is_empty());
}

fn dtor_chain(interp: &Interp, class_key: &str) -> Vec<ChainEntry> {
    let mut out = Vec::new();
    for c in linearize(interp, class_key) {
        if let Some(cls) = interp.oo.classes.get(&c) {
            if let Some(def) = &cls.destructor {
                out.push(ChainEntry {
                    vars: Some(Rc::clone(&cls.variables)),
                    owner: Owner::Class(interp.oo.intern_name(&c)),
                    def: def.clone(),
                });
            }
        }
    }
    out
}

/// Does `key`'s resolution chain reference `class_key` — via the
/// superclass linearisation or via any chain class's mixins?
fn chain_contains(interp: &Interp, key: &str, class_key: &str) -> bool {
    fn class_refs(interp: &Interp, class: &str, target: &str) -> bool {
        for c in linearize(interp, class) {
            if c == target {
                return true;
            }
            if let Some(cls) = interp.oo.classes.get(&c) {
                if cls.mixins.iter().any(|m| m == target) {
                    return true;
                }
            }
        }
        false
    }
    if let Some(obj) = interp.oo.objects.get(key) {
        if class_refs(interp, interp.oo.name_of(obj.class), class_key) {
            return true;
        }
        for m in obj.mixins() {
            if linearize(interp, m).iter().any(|c| c == class_key) {
                return true;
            }
        }
        return false;
    }
    if interp.oo.classes.contains_key(key) {
        return class_refs(interp, key, class_key);
    }
    false
}

/// Destroy an object or class.  Classes cascade onto every object whose
/// chain contains them and every class (subclass or mixin user) whose
/// chain contains them.  Destructor errors are raised *after* removal
/// (tclsh: the object is gone either way).
fn destroy_object(interp: &mut Interp, key: &str, keep_ns: bool) -> Result<Value> {
    if !interp.oo.classes.contains_key(key) && !interp.oo.objects.contains_key(key) {
        return Ok(Value::empty());
    }
    // Already in progress: nothing to do (see [`OoState::destroying`]).
    if !interp.oo.destroying.insert(key.to_string()) {
        return Ok(Value::empty());
    }
    let r = destroy_object_inner(interp, key, keep_ns);
    interp.oo.destroying.remove(key);
    r
}

fn destroy_object_inner(interp: &mut Interp, key: &str, keep_ns: bool) -> Result<Value> {
    let is_class = interp.oo.classes.contains_key(key);
    let is_object = interp.oo.objects.contains_key(key);
    if !is_class && !is_object {
        return Ok(Value::empty());
    }

    let mut dtor_error: Option<Error> = None;
    let mut dtor_result = Value::empty();
    if is_class {
        // Objects first (creation order), then classes.
        let victims: Vec<&'static str> = interp
            .oo
            .creation_order
            .iter()
            .map(|&id| interp.oo.name_of(id))
            .filter(|k| *k != key && interp.oo.objects.contains_key(*k))
            .filter(|k| chain_contains(interp, *k, key))
            .collect();
        for v in victims {
            destroy_object(interp, v, false)?;
        }
        let subvictims: Vec<&'static str> = interp
            .oo
            .creation_order
            .iter()
            .map(|&id| interp.oo.name_of(id))
            .filter(|k| *k != key && interp.oo.classes.contains_key(*k))
            .filter(|k| chain_contains(interp, *k, key))
            .collect();
        for v in subvictims {
            destroy_object(interp, v, false)?;
        }
    } else {
        // D-40①：只跑最具体一个析构器，`next` 沿链继续（tclsh 语义；
        // rtcl 原无条件跑全链，析构器内调 next 时链上析构器双跑）。走
        // exec_chain_entry——ActiveMethod/index、链上每个析构器自己的
        // variable 链接（memoised_proc_def 的 owner 路径）与 next 全部
        // 与普通方法同机制。析构错误在对象移除后抛出（不变）。
        let class_key = interp.oo.objects.get(key).map(|o| interp.oo.name_of(o.class).to_string()).unwrap_or_default();
        let chain = Rc::new(dtor_chain(interp, &class_key));
        if !chain.is_empty() {
            let key_id = interp.oo.intern_name(key);
            let method_id = interp.oo.intern_name("destructor");
            let typed_val = Value::from_str(key);
            // tclsh 析构器帧是 **objc=0 特殊帧**（TclLogCommandInfo 的
            // "Special frame, nothing to report"）：info level 0 为空、
            // 错误日志事件不追加 CALL。
            interp.frame_level0_empty = true;
            match exec_chain_entry(
                interp,
                key_id,
                method_id,
                0,
                &chain,
                &[],
                key,
                &typed_val,
                false,
            ) {
                Ok(v) => dtor_result = v,
                Err(e) => dtor_error = Some(e),
            }
        }
    }

    let ns = object_ns_of(interp, key);
    detach_object(interp, key, ns, keep_ns);
    match dtor_error {
        Some(e) => Err(e),
        // tclsh's destroy returns the destructor chain's result (`next`
        // passes the superclass destructor's value through).
        None => Ok(dtor_result),
    }
}

// ── oo::define / oo::objdefine ─────────────────────────────────────────

fn run_define_script(
    interp: &mut Interp,
    target: DefineTarget,
    script: &str,
    tag_kind: &str,
) -> Result<Value> {
    let name = match &target {
        DefineTarget::Class(c) | DefineTarget::Object(c) => c.clone(),
    };
    interp.oo.define_stack.push(target);
    let prev = core::mem::replace(&mut interp.current_namespace, Rc::from("::oo::define"));
    let r = interp.eval(script);
    interp.current_namespace = prev;
    interp.oo.define_stack.pop();
    if let Err(e) = &r {
        if interp.err_is_error(e) {
            // 出口标记词：oo::define 脚本 = "class"、oo::objdefine 脚本
            // = "object"、类语境的 `self <script>`（对类跑 objdefine 语
            // 境）= "class object"（oracle s1/s2 实测）。
            let tag = format!("in definition script for {tag_kind} \"{name}\"");
            interp.err_exit_frame(&tag);
        }
    }
    r
}

extern "Rust" fn cmd_oo_define(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 3 {
        return Err(Error::wrong_args_with_usage(
            "oo::define",
            3,
            args.len(),
            "className arg ?arg ...?",
        ));
    }
    let typed = args[1].as_str().to_string();
    let canonical = match resolve_object_key(interp, &typed) {
        Some(k) if interp.oo.classes.contains_key(k) => k,
        Some(_) => return Err(does_not_refer!(interp, false, &typed)),
        None => return Err(does_not_refer!(interp, true, &typed)),
    };
    if args.len() == 3 {
        let script = args[2].as_str().to_string();
        // definitionnamespace 的 ns 参数按调用方 ns 解析（p18 实测：
        // `namespace eval ns1 {oo::define C definitionnamespace inner}`
        // → ::ns1::inner）——进语境前捕获。
        let caller_id = interp.oo.intern_name(interp.current_namespace.as_ref());
        let prev_caller =
            core::mem::replace(&mut interp.oo.define_caller_ns, Some(caller_id));
        let r = run_define_script(interp, DefineTarget::Class(canonical.to_string()), &script, "class");
        interp.oo.define_caller_ns = prev_caller;
        r
    } else {
        // Multi-word form: the words form a single command evaluated in the
        // definition context, with no definition-script error frame
        // (tclsh: `oo::define C error foo` reports only the outer frame).
        interp.oo.define_stack.push(DefineTarget::Class(canonical.to_string()));
        let prev_prefix = interp.oo.define_cmd_prefix.replace(format!("oo::define {}", typed));
        let prev = core::mem::replace(&mut interp.current_namespace, Rc::from("::oo::define"));
        let caller_id = interp.oo.intern_name(prev.as_ref());
        let prev_caller = core::mem::replace(&mut interp.oo.define_caller_ns, Some(caller_id));
        let r = interp.dispatch_values(&args[2..]);
        interp.oo.define_caller_ns = prev_caller;
        interp.current_namespace = prev;
        interp.oo.define_cmd_prefix = prev_prefix;
        interp.oo.define_stack.pop();
        r
    }
}

extern "Rust" fn cmd_oo_objdefine(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 3 {
        return Err(Error::wrong_args_with_usage(
            "oo::objdefine",
            3,
            args.len(),
            "objectName arg ?arg ...?",
        ));
    }
    let typed = args[1].as_str().to_string();
    let canonical = match resolve_object_key(interp, &typed) {
        Some(k) => k,
        None => return Err(does_not_refer!(interp, true, &typed)),
    };
    if args.len() == 3 {
        let script = args[2].as_str().to_string();
        // caller-ns 捕获 — see cmd_oo_define.
        let caller_id = interp.oo.intern_name(interp.current_namespace.as_ref());
        let prev_caller =
            core::mem::replace(&mut interp.oo.define_caller_ns, Some(caller_id));
        let r = run_define_script(interp, DefineTarget::Object(canonical.to_string()), &script, "object");
        interp.oo.define_caller_ns = prev_caller;
        r
    } else {
        // Multi-word form — see cmd_oo_define.
        interp.oo.define_stack.push(DefineTarget::Object(canonical.to_string()));
        let prev_prefix = interp.oo.define_cmd_prefix.replace(format!("oo::objdefine {}", typed));
        let prev = core::mem::replace(&mut interp.current_namespace, Rc::from("::oo::define"));
        let caller_id = interp.oo.intern_name(prev.as_ref());
        let prev_caller = core::mem::replace(&mut interp.oo.define_caller_ns, Some(caller_id));
        let r = interp.dispatch_values(&args[2..]);
        interp.oo.define_caller_ns = prev_caller;
        interp.current_namespace = prev;
        interp.oo.define_cmd_prefix = prev_prefix;
        interp.oo.define_stack.pop();
        r
    }
}

/// `::tcl::oo::def word ?arg...?` — hidden dispatcher behind the
/// definition-word procs.
extern "Rust" fn cmd_oo_def(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(Error::wrong_args_with_usage("::tcl::oo::def", 2, args.len(), "word ?arg ...?"));
    }
    let word = args[1].as_str().to_string();
    match def_dispatch(interp, &word, &args[2..]) {
        Ok(v) => Ok(v),
        Err(e) => {
            // tclsh's definition words are core commands: the failing
            // definition script command is the FIRST logged frame
            // (`while executing "method ..."`), with no internal
            // `::tcl::oo::def`/proc-wrapper frames.
            if interp.err_is_error(&e) {
                interp.err_info = None;
                interp.err_calls.clear();
                interp.err_inner = None;
                interp.err_fresh = false;
                interp.err_from_subst = false;
                // The wrapper command (`::tcl::oo::def ...`) must not log
                // its own frame either; the definition-script harness
                // outside logs the real `method/constructor ...` command.
                interp.err_skip_log = true;
            }
            Err(e)
        }
    }
}

// ── the ::oo::define / ::oo::objdefine word commands ───────────────────

/// The context error tclsh prints for every definition word / slot command
/// invoked outside `oo::define`/`oo::objdefine`.
const DEF_CONTEXT_ERR: &str = "this command may only be called from within the context of an ::oo::define or ::oo::objdefine command";

/// `::oo::define::<word>` / `::oo::objdefine::<word>` — the definition
/// words as native commands (tclsh's `info procs ::oo::define::*` is
/// empty).  Inside a definition context the word defers to the def
/// machinery; outside it, non-slot words check arity first (tclsh:
/// `::oo::define::constructor x` → wrong # args naming the invoked
/// command) and then raise the context error; slot words raise the
/// context error immediately.
extern "Rust" fn cmd_oo_define_word(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let key = args[0].as_str();
    let word = interp
        .oo
        .slot_words
        .get(key)
        .map(|w| w.to_string())
        .unwrap_or_else(|| key.rsplit("::").next().unwrap_or(key).to_string());
    if interp.oo.define_stack.is_empty() {
        // P-D：语境外按谱判元数——`context_first` 词（constructor/
        // destructor）语境检查先于元数（一律语境错误）；其余列名词元数
        // 合格才落语境错误；未列名词直接语境错误。语境错误带
        // `TCL OO MONKEY_BUSINESS`（tclsh 实测）。
        let n = args.len() - 1;
        if let Some(spec) = def_word_spec(&word) {
            if !spec.context_first && spec.arity_bad(n) {
                return Err(Error::wrong_args_with_usage(
                    key, spec.min + 1, args.len(), spec.usage,
                ));
            }
        }
        super::list::set_error_code(interp, "TCL OO MONKEY_BUSINESS");
        return Err(Error::Msg(DEF_CONTEXT_ERR.to_string()));
    }
    run_def_word(interp, &word, &args[1..])
}

/// The slot objects (`::oo::define::variable` etc — instances of
/// `::oo::Slot`).  Inside a definition context the slot defers to the def
/// machinery; outside it a **no-arg** call on the defaultOp=NULL slots
/// （filter/variable + 4 个 property slot）走 unknown → --default-
/// operation → `my -append`（0 值即返回，Slot_Append 的 skip==objc 短路
/// ——oracle p12：`::oo::define::variable` → {}；dw5）；其余（-set
/// 默认的 mixin/superclass、任何带参调用）→ 语境错误。
extern "Rust" fn cmd_oo_slot(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let key = args[0].as_str();
    if interp.oo.define_stack.is_empty() {
        let word = interp.oo.slot_words.get(key).map(|w| w.as_str());
        // 默认操作为 -append（即 defaultOp=NULL 的槽）：filter/variable
        // 两个词 + 4 个 property slot。mixin/superclass 的默认是 -set
        // （带语境要求）。
        let outside_get = args.len() == 1
            && (matches!(word, Some("filter") | Some("variable"))
                || key.starts_with("::oo::configuresupport::"));
        if outside_get {
            return Ok(Value::empty());
        }
        return Err(Error::Msg(DEF_CONTEXT_ERR.to_string()));
    }
    let word = interp
        .oo
        .slot_words
        .get(key)
        .map(|w| w.to_string())
        .unwrap_or_else(|| key.rsplit("::").next().unwrap_or(key).to_string());
    run_def_word(interp, &word, &args[1..])
}

/// def_dispatch 的调用外壳。错误面三修②：多词形（`oo::define C mixin
/// …`，define_cmd_prefix 在场）的 oracle 帧形是**单一外层帧**
/// `while executing "oo::define C <word> …"`——直抛的槽错误（mixin/
/// superclass/deletemethod/… 的查找失败、self-mix、constructor 元数）
/// 在 rtcl 本就不落内层帧，外层语句帧即 oracle 形（旧代码在此的
/// ::tcl::oo::def 漏斗式抑制/清除恰好把外层帧吞掉，已撤）。带子语境
/// 求值的词（private <script>、self <script>）的内层帧 + 子语境出口
/// 标记照 oracle 保留——清除会连它们一起抹掉（pw1/s1 实测）。
fn run_def_word(interp: &mut Interp, word: &str, rest: &[Value]) -> Result<Value> {
    def_dispatch(interp, word, rest)
}

/// `::oo::UnknownDefinition` — tclsh's unknown-method machinery hook.
/// Direct calls: 0 args → `bad call of unknown handler`; anything else →
/// the define-context error (oracle ud/ud2).
extern "Rust" fn cmd_oo_unknown_definition(interp: &mut Interp, _args: &[Value]) -> Result<Value> {
    let _ = interp;
    Err(Error::Msg(
        if _args.len() <= 1 {
            "bad call of unknown handler".to_string()
        } else {
            DEF_CONTEXT_ERR.to_string()
        },
    ))
}

/// `::oo::InfoClass` — direct alias of `info class` with the invoked name
/// as the usage prefix (oracle ic2/a6).
extern "Rust" fn cmd_oo_infoclass(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let mut sub: Vec<Value> = vec![args[0].clone(), Value::from_str("class")];
    sub.extend_from_slice(&args[1..]);
    info_class(interp, &sub, &args[0].as_str().to_string())
}

/// `::oo::InfoClass::<sub>` — delegation to the info-class machinery with
/// the invoked name as the usage prefix (oracle a5/a6/a7).
extern "Rust" fn cmd_oo_infoclass_sub(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let key = args[0].as_str();
    let word = interp
        .oo
        .slot_words
        .get(key)
        .map(|w| w.to_string())
        .unwrap_or_else(|| key.rsplit("::").next().unwrap_or(key).to_string());
    let mut sub: Vec<Value> = vec![
        args[0].clone(),
        Value::from_str("class"),
        Value::from_str(word.as_str()),
    ];
    sub.extend_from_slice(&args[1..]);
    info_class(interp, &sub, &args[0].as_str().to_string())
}

/// `::oo::InfoObject` — see [`cmd_oo_infoclass`].
extern "Rust" fn cmd_oo_infoobject(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let mut sub: Vec<Value> = vec![args[0].clone(), Value::from_str("object")];
    sub.extend_from_slice(&args[1..]);
    info_object(interp, &sub, &args[0].as_str().to_string())
}

/// `::oo::InfoObject::<sub>` — see [`cmd_oo_infoclass_sub`].
extern "Rust" fn cmd_oo_infoobject_sub(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let key = args[0].as_str();
    let word = interp
        .oo
        .slot_words
        .get(key)
        .map(|w| w.to_string())
        .unwrap_or_else(|| key.rsplit("::").next().unwrap_or(key).to_string());
    let mut sub: Vec<Value> = vec![
        args[0].clone(),
        Value::from_str("object"),
        Value::from_str(word.as_str()),
    ];
    sub.extend_from_slice(&args[1..]);
    info_object(interp, &sub, &args[0].as_str().to_string())
}

// ── definition words ───────────────────────────────────────────────────

fn parse_param_list(interp: &mut Interp, text: &str) -> Result<Vec<(String, Option<String>)>> {
    let items = Value::from_str(text).as_list().unwrap_or_else(|| vec![Value::from_str(text)]);
    let mut specs: Vec<(String, Option<String>)> = Vec::new();
    let mut formal_error = |interp: &mut Interp, msg: String| -> Result<()> {
        super::list::set_error_code(interp, "TCL OPERATION PROC FORMALARGUMENTFORMAT");
        Err(Error::Msg(msg))
    };
    for item in items {
        let parts = item.as_list().unwrap_or_else(|| vec![item.clone()]);
        // tclProc.c definition-time validation order: too many fields →
        // empty name → scan the name for an array element (`(` before a
        // trailing `)`) or `::`.
        if parts.len() > 2 {
            formal_error(
                interp,
                format!(
                    "too many fields in argument specifier \"{}\"",
                    item.as_str()
                ),
            )?;
        }
        if parts.is_empty() || parts[0].as_str().is_empty() {
            formal_error(interp, "argument with no name".to_string())?;
        }
        let name = parts[0].as_str();
        let bytes = name.as_bytes();
        let last = bytes.len().saturating_sub(1);
        let mut i = 0;
        while i < last {
            if bytes[i] == b'(' {
                if bytes[last] == b')' {
                    formal_error(
                        interp,
                        format!("formal parameter \"{}\" is an array element", name),
                    )?;
                }
            } else if bytes[i] == b':' && bytes.get(i + 1) == Some(&b':') {
                formal_error(
                    interp,
                    format!("formal parameter \"{}\" is not a simple name", name),
                )?;
            }
            i += 1;
        }
        if parts.len() == 2 {
            specs.push((parts[0].as_str().to_string(), Some(parts[1].as_str().to_string())));
        } else {
            specs.push((parts[0].as_str().to_string(), None));
        }
    }
    Ok(specs)
}

/// `Tcl_GetIndexFromObj`: exact match first, then a unique prefix;
/// ambiguous or unknown words raise tclsh's `export flag` message with
/// `TCL LOOKUP INDEX {export flag} <word>`.
fn parse_export_flag(interp: &mut Interp, word: &str) -> Result<bool> {
    const MODES: [&str; 3] = ["-export", "-private", "-unexport"];
    if let Some(m) = MODES.iter().find(|m| **m == word) {
        return Ok(*m == "-export");
    }
    let hits: Vec<&str> = MODES.iter().filter(|m| m.starts_with(word)).copied().collect();
    if hits.len() == 1 {
        return Ok(hits[0] == "-export");
    }
    let kind = if hits.is_empty() { "bad" } else { "ambiguous" };
    super::list::set_error_code(
        interp,
        &format!(
            "TCL LOOKUP INDEX {{export flag}} {}",
            crate::value::tcl_quote(word)
        ),
    );
    Err(Error::Msg(format!(
        "{} export flag \"{}\": must be -export, -private, or -unexport",
        kind, word
    )))
}

fn name_exports(name: &str) -> bool {
    matches!(name.as_bytes().first(), Some(c) if c.is_ascii_lowercase())
}

/// Record an `export`/`unexport` mention of a name with no own method
/// (the target's mentioned bookkeeping list).
fn record_mention(interp: &mut Interp, target: &DefineTarget, name: &str) {
    let own = take_method_place(interp, target, name);
    if own {
        return;
    }
    match target {
        DefineTarget::Class(c) => {
            if let Some(cl) = interp.oo.classes.get_mut(c) {
                if !cl.mentioned.iter().any(|m| m == name) {
                    cl.mentioned.push(name.to_string());
                }
            }
        }
        DefineTarget::Object(o) => {
            if let Some(ob) = interp.oo.objects.get_mut(o.as_str()) {
                let m = &mut ob.extra_mut().mentioned;
                if !m.iter().any(|x| x == name) {
                    m.push(name.to_string());
                }
            }
        }
    }
}

/// Consume a mention (deletemethod/renamemethod on a name that only
/// export/unexport bookkept).  true ⇒ name was mentioned.
fn take_mention(interp: &mut Interp, target: &DefineTarget, name: &str) -> bool {
    match target {
        DefineTarget::Class(c) => {
            if let Some(cl) = interp.oo.classes.get_mut(c) {
                if let Some(p) = cl.mentioned.iter().position(|m| m == name) {
                    cl.mentioned.remove(p);
                    return true;
                }
            }
        }
        DefineTarget::Object(o) => {
            if let Some(ob) = interp.oo.objects.get_mut(o.as_str()) {
                if let Some(ex) = ob.extra.as_deref_mut() {
                    if let Some(p) = ex.mentioned.iter().position(|m| m == name) {
                        ex.mentioned.remove(p);
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Own-method existence probe (no take).
fn take_method_place(interp: &mut Interp, target: &DefineTarget, name: &str) -> bool {
    match target {
        DefineTarget::Class(c) => interp
            .oo
            .classes
            .get(c)
            .map(|cl| cl.methods.iter().any(|(n, _)| n == name) || cl.obj_methods.iter().any(|(n, _)| n == name))
            .unwrap_or(false),
        DefineTarget::Object(o) => interp
            .oo
            .objects
            .get(o.as_str())
            .map(|ob| ob.methods().iter().any(|(n, _)| n == name))
            .unwrap_or(false),
    }
}

/// 定义词的元数/语境谱（P-D）：`method`/`forward`/`export` 在语境外先查
/// 元数、元数合格才落语境错误；`constructor`/`destructor` 语境检查**先于**
/// 元数（语境外一律语境错误）。「语境直调」与「def_dispatch」两处共用此表，
/// 不再各写一份 arity 分支。
#[derive(Clone, Copy)]
struct DefWordSpec {
    min: usize,
    max: Option<usize>,
    usage: &'static str,
    context_first: bool,
}

impl DefWordSpec {
    #[inline]
    fn arity_bad(&self, n: usize) -> bool {
        n < self.min || self.max.map_or(false, |m| n > m)
    }
}

fn def_word_spec(word: &str) -> Option<DefWordSpec> {
    Some(match word {
        "method" => DefWordSpec { min: 3, max: Some(4), usage: "name ?option? args body", context_first: false },
        "forward" => DefWordSpec { min: 2, max: None, usage: "name cmdName ?arg ...?", context_first: false },
        "export" => DefWordSpec { min: 1, max: None, usage: "name ?name ...?", context_first: false },
        "constructor" => DefWordSpec { min: 2, max: Some(2), usage: "arguments body", context_first: true },
        "destructor" => DefWordSpec { min: 1, max: Some(1), usage: "body", context_first: true },
        "renamemethod" => DefWordSpec { min: 2, max: Some(2), usage: "oldName newName", context_first: false },
        _ => return None,
    })
}

/// Apply a definition word to the open definition target.
fn def_dispatch(interp: &mut Interp, word: &str, rest: &[Value]) -> Result<Value> {
    let target = match interp.oo.define_stack.last() {
        Some(t) => t.clone(),
        None => return Err(Error::invalid_command(word)),
    };
    // Multi-word form: tclsh's arity messages name the outer definition
    // command (`oo::define C method name args body`); inside a definition
    // script the bare word is named instead.
    let cmd_name = match &interp.oo.define_cmd_prefix {
        Some(prefix) => format!("{} {}", prefix, word),
        None => word.to_string(),
    };
    // P-D：元数统一在入口按谱判定（语境检查先/后于元数的分叉已在
    // `def_word_spec` 的 `context_first` 体现——此处是已入语境，一律先
    // 元数；语境外由 [`cmd_oo_define_word`] 处理 context_first）。
    if let Some(spec) = def_word_spec(word) {
        if spec.arity_bad(rest.len()) {
            return Err(Error::wrong_args_with_usage(
                &cmd_name,
                spec.min + 1,
                rest.len() + 1,
                spec.usage,
            ));
        }
    }
    match word {
        "method" => {
            let name = rest[0].as_str().to_string();
            let exported = if rest.len() == 4 {
                parse_export_flag(interp, rest[1].as_str())?
            } else {
                // TIP500：`private` 语境内的 method 定义强制不导出。
                !interp.oo.define_private && name_exports(&name)
            };
            let arg_idx = rest.len() - 2;
            let params = parse_param_list(interp, rest[arg_idx].as_str())?;
            let def = MethodDef {
                params: params.into(),
                body: interp.oo.intern_name(rest[arg_idx + 1].as_str()),
                exported,
                kind: MethodKind::Tcl,
                proc_memo: fresh_memo(), head_cache: RefCell::new(None),
            };
            set_method(interp, &target, &name, def)
        }
        "forward" => {
            let name = rest[0].as_str().to_string();
            // TIP500：private 语境内的 forward 定义同样强制不导出。
            let exported = !interp.oo.define_private && name_exports(&name);
            let def = MethodDef {
                params: Vec::new().into(),
                body: interp.oo.intern_name(""),
                exported,
                kind: MethodKind::Forward {
                    cmd: rest[1].as_str().to_string(),
                    prefix: rest[2..].iter().map(|v| v.as_str().to_string()).collect(),
                },
                proc_memo: fresh_memo(), head_cache: RefCell::new(None),
            };
            set_method(interp, &target, &name, def)
        }
        "mixin" => {
            let mut mixins: Vec<String> = Vec::new();
            for arg in rest {
                let typed = arg.as_str();
                let canonical = match resolve_object_key(interp, typed) {
                    Some(k) => k,
                    None => return Err(does_not_refer!(interp, true, typed)),
                };
                if !interp.oo.classes.contains_key(canonical) {
                    if canonical == def_target_name(&target) {
                        return Err(Error::Msg("may not mix a class into itself".to_string()));
                    }
                    super::list::set_error_code(
                        interp,
                        &format!("TCL LOOKUP CLASS {}", typed),
                    );
                    return Err(Error::Msg("may only mix in classes".to_string()));
                }
                if canonical == def_target_name(&target) {
                    return Err(Error::Msg("may not mix a class into itself".to_string()));
                }
                mixins.push(canonical.to_string());
            }
            // D-41⑦：间接环（M mixin A、A 的 superclass 是 M）在定义时
            // 即报——沿 mixin+superclass 边从新 mixin 名单出发，回到
            // 目标类即环（linearize 的深度 64 截断不再静默吞）。
            if let DefineTarget::Class(cname) = &target {
                // seen 不预置目标——目标由 c == cname 判定（预置会把
                // 回边挡掉，环永远查不出来）。
                let mut seen: Vec<String> = Vec::new();
                let mut frontier = mixins.clone();
                let mut cyc = false;
                let mut depth = 0;
                while !frontier.is_empty() && depth < 64 {
                    depth += 1;
                    let mut next: Vec<String> = Vec::new();
                    for c in &frontier {
                        if c == cname {
                            cyc = true;
                            break;
                        }
                        if let Some(cls) = interp.oo.classes.get(c) {
                            for m in cls.mixins.iter().chain(cls.superclasses.iter()) {
                                if !seen.contains(m) {
                                    seen.push(m.clone());
                                    next.push(m.clone());
                                }
                            }
                        }
                    }
                    if cyc {
                        break;
                    }
                    frontier = next;
                }
                if cyc {
                    return Err(Error::Msg(
                        "may not mix a class into itself".to_string(),
                    ));
                }
            }
            match target {
                DefineTarget::Object(name) => {
                    if let Some(o) = interp.oo.objects.get_mut(name.as_str()) {
                        o.extra_mut().mixins = mixins;
                    } else if let Some(c) = interp.oo.classes.get_mut(&name) {
                        c.obj_mixins = mixins;
                    }
                }
                DefineTarget::Class(name) => {
                    if let Some(c) = interp.oo.classes.get_mut(&name) {
                        c.mixins = mixins;
                    }
                }
            }
            bump_mutation_stamp(interp);
            Ok(Value::empty())
        }
        "superclass" => {
            if let DefineTarget::Object(_) = target {
                return Err(Error::invalid_command(word));
            }
            let target_name = def_target_name(&target);
            let mut supers: Vec<String> = Vec::new();
            for arg in rest {
                let typed = arg.as_str();
                let canonical = match resolve_object_key(interp, typed) {
                    Some(k) => k,
                    None => return Err(does_not_refer!(interp, true, typed)),
                };
                if !interp.oo.classes.contains_key(canonical) {
                    super::list::set_error_code(
                        interp,
                        &format!("TCL LOOKUP CLASS {}", typed),
                    );
                    return Err(Error::Msg("only a class can be a superclass".to_string()));
                }
                if canonical == target_name
                    || linearize(interp, canonical).contains(&target_name)
                {
                    return Err(Error::Msg(
                        "attempt to form circular dependency graph".to_string(),
                    ));
                }
                supers.push(canonical.to_string());
            }
            if let DefineTarget::Class(name) = target {
                if let Some(c) = interp.oo.classes.get_mut(&name) {
                    // D-40⑥：`oo::define C {superclass}`（空名单）重置为
                    // ::oo::object（tclsh 语义——实例从此保有 destroy）。
                    if supers.is_empty() {
                        supers.push("::oo::object".to_string());
                    }
                    c.superclasses = supers;
                }
            }
            bump_mutation_stamp(interp);
            Ok(Value::empty())
        }
        "constructor" => {
            if let DefineTarget::Object(_) = target {
                return Err(Error::invalid_command(word));
            }
            // 构造器 body **恰为空串**时 tclsh 根本不定义构造器（`info
            // class constructor` 返回空、默认构造器接受任意实参），并清除
            // 既有定义；body 非空（含仅空格/`;`）则与 method 同规校验
            // （定义期报 `formal parameter ... is an array element`，EC
            // TCL OPERATION PROC FORMALARGUMENTFORMAT）。
            if rest[1].as_str().is_empty() {
                if let DefineTarget::Class(name) = &target {
                    if let Some(c) = interp.oo.classes.get_mut(name) {
                        c.constructor = None;
                    }
                }
                bump_mutation_stamp(interp);
                return Ok(Value::empty());
            }
            let params = parse_param_list(interp, rest[0].as_str())?;
            let body_id = interp.oo.intern_name(rest[1].as_str());
            if let DefineTarget::Class(name) = target {
                if let Some(c) = interp.oo.classes.get_mut(&name) {
                    c.constructor = Some(MethodDef {
                        params: params.into(),
                        body: body_id,
                        exported: false,
                        kind: MethodKind::Tcl,
                        proc_memo: fresh_memo(), head_cache: RefCell::new(None),
                    });
                }
            }
            bump_mutation_stamp(interp);
            Ok(Value::empty())
        }
        "destructor" => {
            if let DefineTarget::Object(_) = target {
                return Err(Error::invalid_command(word));
            }
            let body_id = interp.oo.intern_name(rest[0].as_str());
            if let DefineTarget::Class(name) = target {
                if let Some(c) = interp.oo.classes.get_mut(&name) {
                    c.destructor = Some(MethodDef {
                        params: Vec::new().into(),
                        body: body_id,
                        exported: false,
                        kind: MethodKind::Tcl,
                        proc_memo: fresh_memo(), head_cache: RefCell::new(None),
                    });
                }
            }
            bump_mutation_stamp(interp);
            Ok(Value::empty())
        }
        "export" => {
            for arg in rest {
                set_export(interp, &target, arg.as_str(), true);
                record_mention(interp, &target, arg.as_str());
            }
            Ok(Value::empty())
        }
        "unexport" => {
            for arg in rest {
                if !set_export(interp, &target, arg.as_str(), false) {
                    // Hiding a method this class does not define shadows the
                    // inherited implementation.
                    match &target {
                        DefineTarget::Class(name) => {
                            if let Some(c) = interp.oo.classes.get_mut(name) {
                                if !c.hidden.iter().any(|h| h == arg.as_str()) {
                                    c.hidden.push(arg.as_str().to_string());
                                }
                            }
                        }
                        DefineTarget::Object(name) => {
                            if let Some(o) = interp.oo.objects.get_mut(name.as_str()) {
                                let h = &mut o.extra_mut().hidden;
                                if !h.iter().any(|x| x == arg.as_str()) {
                                    h.push(arg.as_str().to_string());
                                }
                            }
                        }
                    }
                }
                record_mention(interp, &target, arg.as_str());
            }
            bump_mutation_stamp(interp);
            Ok(Value::empty())
        }
        "deletemethod" => {
            for arg in rest {
                // 自有方法限定（tclsh p13：对继承名 deletemethod →
                // `method m does not exist`，类创建脚本中止）。但
                // export/unexport **提及过**的名字静默消费（oo7 d15/
                // u2：unexport nosuchmeth 后 deletemethod 同名 → 无事；
                // u5/u6/n3：未提及 → 报错）。
                if take_method(interp, &target, arg.as_str()).is_none()
                    && !take_mention(interp, &target, arg.as_str())
                {
                    return Err(Error::Msg(format!("method {} does not exist", arg.as_str())));
                }
                delete_method(interp, &target, arg.as_str());
            }
            Ok(Value::empty())
        }
        "variable" => {
            // Validate every name first (tclsh adds none on error).
            for arg in rest {
                let name = arg.as_str();
                if name.contains("::") {
                    return Err(Error::Msg(format!(
                        "invalid declared variable name \"{}\": must not contain namespace separators",
                        name
                    )));
                }
                if name.contains('(') {
                    return Err(Error::Msg(format!(
                        "invalid declared variable name \"{}\": must not refer to an array element",
                        name
                    )));
                }
            }
            for arg in rest {
                let name = arg.as_str().to_string();
                // TIP500：private 语境的 variable 声明进私有名单（标准
                // variables 清单不列——oracle p18 实测）。
                if interp.oo.define_private {
                    match &target {
                        DefineTarget::Class(name2) => {
                            if let Some(c) = interp.oo.classes.get_mut(name2) {
                                if !c.private_variables.contains(&name) {
                                    c.private_variables.push(name);
                                }
                            }
                        }
                        DefineTarget::Object(name2) => {
                            if let Some(o) = interp.oo.objects.get_mut(name2.as_str()) {
                                let pv = &mut o.extra_mut().private_variables;
                                if !pv.contains(&name) {
                                    pv.push(name);
                                }
                            } else if let Some(c) = interp.oo.classes.get_mut(name2) {
                                if !c.private_variables.contains(&name) {
                                    c.private_variables.push(name);
                                }
                            }
                        }
                    }
                    continue;
                }
                match &target {
                    DefineTarget::Class(name2) => {
                        if let Some(c) = interp.oo.classes.get_mut(name2) {
                            if !c.variables.contains(&name) {
                                let mut v = (*c.variables).clone();
                                v.push(name);
                                c.variables = Rc::new(v);
                            }
                        }
                    }
                    DefineTarget::Object(name2) => {
                        if let Some(o) = interp.oo.objects.get_mut(name2.as_str()) {
                            let ex = o.extra_mut();
                            let already = ex.variables.as_ref().is_some_and(|v| v.contains(&name));
                            if !already {
                                let mut v = ex.variables.as_deref().cloned().unwrap_or_default();
                                v.push(name);
                                ex.variables = Some(Rc::new(v));
                            }
                        } else if let Some(c) = interp.oo.classes.get_mut(name2) {
                            if !c.obj_variables.contains(&name) {
                                let mut v = (*c.obj_variables).clone();
                                v.push(name);
                                c.obj_variables = Rc::new(v);
                            }
                        }
                    }
                }
            }
            bump_mutation_stamp(interp);
            Ok(Value::empty())
        }
        "filter" => {
            match target {
                DefineTarget::Class(name) => {
                    if let Some(c) = interp.oo.classes.get_mut(&name) {
                        c.filters = rest.iter().map(|v| v.as_str().to_string()).collect();
                    }
                }
                // D-41②：对象级 filter 也生效（原静默吞掉）。
                DefineTarget::Object(name) => {
                    if let Some(o) = interp.oo.objects.get_mut(name.as_str()) {
                        o.extra_mut().filters =
                            rest.iter().map(|v| v.as_str().to_string()).collect();
                    }
                }
            }
            bump_mutation_stamp(interp);
            Ok(Value::empty())
        }
        "renamemethod" => {
            let from = rest[0].as_str().to_string();
            let to = rest[1].as_str().to_string();
            // 自有方法限定（tclsh p12：对继承名 renamemethod →
            // `method m does not exist`）。
            let def = take_method(interp, &target, &from);
            match def {
                Some(mut def) => {
                    def.exported = name_exports(&to);
                    set_method(interp, &target, &to, def)?;
                }
                None if take_mention(interp, &target, &from) => {}
                None => {
                    return Err(Error::Msg(format!("method {} does not exist", from)));
                }
            }
            Ok(Value::empty())
        }
        "self" => {
            // 定义语境的 self（TIP470/500，define.n METHOD: self）：
            // 无参 → 当前定义目标名（oo-36.1：`oo::define oo::object
            // self` → ::oo::object）。类定义语境（oo::define）的其余
            // 形态 = 对该类做 oo::objdefine（`self <script>` 求值脚本、
            // `self <word> <args>` 词派发，落到 obj_methods 表）；对象
            // 定义语境（oo::objdefine）的 self 是 TIP470 原形——只收
            // 无参，带参 → `wrong # args: should be "self"`（p7 实测）。
            if rest.is_empty() {
                return Ok(Value::from_str(&def_target_name(&target)));
            }
            match target {
                DefineTarget::Object(_) => {
                    return Err(Error::wrong_args_with_usage(&cmd_name, 1, rest.len() + 1, ""));
                }
                DefineTarget::Class(cname) => {
                    let obj_target = DefineTarget::Object(cname.clone());
                    let script = Value::from_list(rest);
                    *interp.oo.define_stack.last_mut().unwrap() = obj_target.clone();
                    // 单脚本形（rest 只 1 词）走 tclsh 的 objc==2 分支，
                    // 命令头即脚本首词；多词形经 ensemble 重写带上 `self`。
                    let prev_prefix = if rest.len() == 1 {
                        interp.oo.define_cmd_prefix.take()
                    } else {
                        let base = interp.oo.define_cmd_prefix.clone();
                        interp.oo.define_cmd_prefix = Some(match base.as_deref() {
                            Some(p) if !p.is_empty() => format!("{} self", p),
                            _ => "self".to_string(),
                        });
                        base
                    };
                    let r = run_define_script(interp, obj_target, script.as_str(), "class object");
                    interp.oo.define_cmd_prefix = prev_prefix;
                    // run_define_script 弹栈——恢复类目标（外层 define
                    // 脚本还开着）。
                    interp.oo.define_stack.push(DefineTarget::Class(cname));
                    r
                }
            }
        }
        "definitionnamespace" => {
            // TIP524（define.n METHOD: definitionnamespace）：仅
            // oo::define 语境的词（objdefine 词表没有它——oracle p8：
            // `oo::objdefine C1 definitionnamespace` → invalid command
            // name）。根类锁定（C 源：ROOT_OBJECT|ROOT_CLASS 检查在
            // 元数/kind 之前）→ `may not modify the definition namespace
            // of the root classes`（EC TCL OO MONKEY_BUSINESS）。
            if matches!(def_target_name(&target).as_str(), "::oo::object" | "::oo::class") {
                super::list::set_error_code(interp, "TCL OO MONKEY_BUSINESS");
                return Err(Error::Msg(
                    "may not modify the definition namespace of the root classes".to_string(),
                ));
            }
            if rest.len() != 1 && rest.len() != 2 {
                return Err(Error::wrong_args_with_usage(
                    &cmd_name, 2, rest.len() + 1, "?kind? namespace",
                ));
            }
            let kind = if rest.len() == 2 {
                const KINDS: &[&str] = &["-class", "-instance"];
                match resolve_sub(rest[0].as_str(), KINDS) {
                    Some(k) => k,
                    None => {
                        super::list::set_error_code(
                            interp,
                            &format!("TCL LOOKUP INDEX kind {}", rest[0].as_str()),
                        );
                        return Err(Error::Msg(format!(
                            "bad kind \"{}\": must be -class or -instance",
                            rest[0].as_str()
                        )));
                    }
                }
            } else {
                "-class"
            };
            // ns 以**调用方** ns 解析（GetNamespaceInOuterContext；
            // define_caller_ns 由 cmd_oo_define/objdefine 捕获）。空串 =
            // 解除（doc：namespaceName 为空即断开）。
            let ns_arg = rest[rest.len() - 1].as_str().to_string();
            let ns_value = if ns_arg.is_empty() {
                None
            } else {
                let caller = interp
                    .oo
                    .define_caller_ns
                    .map_or("", |id| interp.oo.name_of(id));
                let canon = if ns_arg.starts_with("::") {
                    ns_arg.clone()
                } else {
                    super::namespace::qualify(caller, &ns_arg)
                };
                if !interp.ns_exists(&canon) {
                    super::list::set_error_code(
                        interp,
                        &format!("TCL LOOKUP NAMESPACE {ns_arg}"),
                    );
                    return Err(Error::Msg(format!(
                        "namespace \"{}\" not found in \"{}\"",
                        ns_arg, caller
                    )));
                }
                Some(canon)
            };
            if let DefineTarget::Class(cname) = &target {
                if let Some(c) = interp.oo.classes.get_mut(cname) {
                    match kind {
                        "-class" => c.defns_class = ns_value,
                        _ => c.defns_instance = ns_value,
                    }
                }
            }
            Ok(Value::empty())
        }
        "private" => {
            // TIP500（define.n METHOD: private）：无参 → 私有语境布尔
            // （C 源 IsPrivateDefine；oracle p13：`oo::define C1 private`
            // → 0）；`private <script>` / `private <cmd> <args...>` 在
            // 私有语境里求值——语境内的 method/forward 定义不导出、
            // variable 声明进私有名单。嵌套 private 无累积效应。
            if rest.is_empty() {
                return Ok(Value::from_str(if interp.oo.define_private { "1" } else { "0" }));
            }
            let saved = interp.oo.define_private;
            interp.oo.define_private = true;
            let r = if rest.len() == 1 {
                // `private <script>` 求值是它自己的定义脚本语境——错误
                // 出语境时带本语境的 `(in definition script …)` 出口帧
                // （oracle pw1/pw2：多词形 `oo::define C private nosuch`
                // 与脚本形 `{private nosuch}` 的帧序都含此标记）。
                // 单脚本形里命令头就是脚本自身首词（tclsh 走 objc==2
                // 的 TclEvalObjEx 分支），故显示前缀置空。
                let tag = if matches!(target, DefineTarget::Class(_)) {
                    "class"
                } else {
                    "object"
                };
                let t = target.clone();
                let prev_prefix = interp.oo.define_cmd_prefix.take();
                let r = run_define_script(interp, t, rest[0].as_str(), tag);
                interp.oo.define_cmd_prefix = prev_prefix;
                r
            } else {
                // 多词形：tclsh 经 ensemble 重写，头含 `private` 词。
                let prev_prefix = interp.oo.define_cmd_prefix.clone();
                let joined = match prev_prefix.as_deref() {
                    Some(p) if !p.is_empty() => format!("{} private", p),
                    _ => "private".to_string(),
                };
                interp.oo.define_cmd_prefix = Some(joined);
                let r = def_dispatch(interp, rest[0].as_str(), &rest[1..]);
                interp.oo.define_cmd_prefix = prev_prefix;
                r
            };
            interp.oo.define_private = saved;
            r
        }
        "property" => def_property(interp, &target, rest),
        _ => Err(Error::invalid_command(word)),
    }
}

/// 9.1 `property` definition word (oo::configurable classes/instances).
fn def_property(interp: &mut Interp, target: &DefineTarget, rest: &[Value]) -> Result<Value> {
    let configurable = match target {
        DefineTarget::Class(c) => interp.oo.classes.get(c).is_some_and(|x| x.configurable),
        DefineTarget::Object(o) => {
            if let Some(obj) = interp.oo.objects.get(o.as_str()) {
                interp
                    .oo
                    .classes
                    .get(interp.oo.name_of(obj.class))
                    .is_some_and(|c| c.configurable)
            } else {
                interp.oo.classes.get(o).is_some_and(|c| c.configurable)
            }
        }
    };
    if !configurable {
        return Err(Error::invalid_command("property"));
    }
    if rest.is_empty() {
        return Err(Error::wrong_args_with_usage(
            "property",
            2,
            rest.len() + 1,
            "name ?-kind kind? ?-get script? ?-set script? ?name ...?",
        ));
    }
    let mut props: Vec<PropertyDef> = Vec::new();
    let mut i = 0;
    while i < rest.len() {
        let name = rest[i].as_str().to_string();
        if name.starts_with('-') {
            return Err(Error::Msg(format!("bad property name \"{}\"", name)));
        }
        i += 1;
        let mut kind = PropKind::ReadWrite;
        let mut getter = None;
        let mut setter = None;
        while i < rest.len() && rest[i].as_str().starts_with('-') {
            let opt = rest[i].as_str().to_string();
            if i + 1 >= rest.len() {
                return Err(Error::wrong_args_with_usage(
                    "property",
                    3,
                    rest.len() + 1,
                    "name ?-kind kind? ?-get script? ?-set script? ?name ...?",
                ));
            }
            let val = rest[i + 1].as_str().to_string();
            i += 2;
            match opt.as_str() {
                "-kind" => {
                    kind = match val.as_str() {
                        "readable" => PropKind::Readable,
                        "writable" => PropKind::Writable,
                        "readwrite" => PropKind::ReadWrite,
                        _ => {
                            return Err(Error::Msg(format!(
                                "bad property kind \"{}\": must be readable, writable, or readwrite",
                                val
                            )))
                        }
                    }
                }
                "-get" => getter = Some(interp.oo.intern_name(val.as_str())),
                "-set" => setter = Some(interp.oo.intern_name(val.as_str())),
                _ => {
                    return Err(Error::Msg(format!(
                        "bad option \"{}\": must be -get, -kind, or -set",
                        opt
                    )))
                }
            }
        }
        props.push(PropertyDef { name, kind, getter, setter });
    }
    for p in props {
        match target {
            DefineTarget::Class(c) => {
                if let Some(cl) = interp.oo.classes.get_mut(c) {
                    cl.properties.retain(|q| q.name != p.name);
                    cl.properties.push(p);
                }
            }
            DefineTarget::Object(o) => {
                if let Some(obj) = interp.oo.objects.get_mut(o.as_str()) {
                    let props = &mut obj.extra_mut().properties;
                    props.retain(|q| q.name != p.name);
                    props.push(p);
                } else if let Some(cl) = interp.oo.classes.get_mut(o) {
                    cl.properties.retain(|q| q.name != p.name);
                    cl.properties.push(p);
                }
            }
        }
    }
    bump_mutation_stamp(interp);
    Ok(Value::empty())
}

fn def_target_name(target: &DefineTarget) -> String {
    match target {
        DefineTarget::Class(c) | DefineTarget::Object(c) => c.clone(),
    }
}

/// Insert or replace a method in the target's own table (redefinition
/// resets the export state to the name-derived default).
fn set_method(interp: &mut Interp, target: &DefineTarget, name: &str, def: MethodDef) -> Result<Value> {
    match target {
        DefineTarget::Class(cn) => {
            if let Some(c) = interp.oo.classes.get_mut(cn) {
                if let Some(slot) = c.methods.iter_mut().find(|(n, _)| n == name) {
                    slot.1 = def;
                } else {
                    c.methods.push((name.to_string(), def));
                }
            }
        }
        DefineTarget::Object(on) => {
            if let Some(o) = interp.oo.objects.get_mut(on.as_str()) {
                let methods = &mut o.extra_mut().methods;
                if let Some(slot) = methods.iter_mut().find(|(n, _)| n == name) {
                    slot.1 = def;
                } else {
                    methods.push((name.to_string(), def));
                }
            } else if let Some(c) = interp.oo.classes.get_mut(on) {
                if let Some(slot) = c.obj_methods.iter_mut().find(|(n, _)| n == name) {
                    slot.1 = def;
                } else {
                    c.obj_methods.push((name.to_string(), def));
                }
            }
        }
    }
    bump_mutation_stamp(interp);
    Ok(Value::empty())
}

fn find_table_mut<'a>(
    interp: &'a mut Interp,
    target: &DefineTarget,
) -> Option<&'a mut Vec<(String, MethodDef)>> {
    match target {
        DefineTarget::Class(cn) => interp.oo.classes.get_mut(cn).map(|c| &mut c.methods),
        DefineTarget::Object(on) => match interp.oo.objects.get_mut(on.as_str()) {
            Some(o) => Some(&mut o.extra_mut().methods),
            None => interp.oo.classes.get_mut(on).map(|c| &mut c.obj_methods),
        },
    }
}

fn set_export(interp: &mut Interp, target: &DefineTarget, name: &str, exported: bool) -> bool {
    bump_mutation_stamp(interp);
    // D-41⑤：对象目标的 unexport 隐藏（继承方法也藏——hidden 名单），
    // export 解除。类目标的同名方法仍走 exported 位。
    if let DefineTarget::Object(oname) = target {
        if let Some(o) = interp.oo.objects.get_mut(oname.as_str()) {
            let ex = o.extra_mut();
            // 对象自有方法：exported 位是权威（method Foo 定义的私有
            // 方法经 export Foo 转正——oo-4.1）。
            if let Some(slot) = ex.methods.iter_mut().find(|(n, _)| n == name) {
                slot.1.exported = exported;
                if exported {
                    ex.hidden.retain(|h| h != name);
                }
                return true;
            }
            // 未定义名：unexport 隐藏继承实现；export 解除隐藏。
            if exported {
                ex.hidden.retain(|h| h != name);
            } else if !ex.hidden.iter().any(|h| h == name) {
                ex.hidden.push(name.to_string());
            }
            return true;
        }
        return false;
    }
    if let Some(table) = find_table_mut(interp, target) {
        if let Some(slot) = table.iter_mut().find(|(n, _)| n == name) {
            slot.1.exported = exported;
            return true;
        }
    }
    false
}

fn take_method(interp: &mut Interp, target: &DefineTarget, name: &str) -> Option<MethodDef> {
    bump_mutation_stamp(interp);
    if let Some(table) = find_table_mut(interp, target) {
        if let Some(pos) = table.iter().position(|(n, _)| n == name) {
            return Some(table.remove(pos).1);
        }
    }
    None
}

fn delete_method(interp: &mut Interp, target: &DefineTarget, name: &str) {
    bump_mutation_stamp(interp);
    if let Some(table) = find_table_mut(interp, target) {
        if let Some(pos) = table.iter().position(|(n, _)| n == name) {
            table.remove(pos);
        }
    }
}

// ── rename interop（D-42①②）───────────────────────────────────────────

/// `rename` 的 OO 侧：对象/类命令改名时 oo 侧表（objects/classes/
/// creation_order/引用边）随键迁移；新名为空 = destroy（析构器照跑，
/// 命令摘除）。类重键同时清扫实例 .class 与子类/混入引用边。
pub(crate) fn oo_rename(interp: &mut Interp, old_key: &str, new_key: &str) -> Result<()> {
    // oo 表键恒为 ::-canonical；命令表则裸/限定双注册（顶层对象）——
    // 两个变体都搬。
    let canon = |k: &str| {
        if k.starts_with("::") {
            k.to_string()
        } else {
            format!("::{}", k)
        }
    };
    let oo_old = canon(old_key);
    if new_key.is_empty() {
        destroy_object(interp, &oo_old, false)?;
        return Ok(());
    }
    let oo_new = canon(new_key);
    bump_mutation_stamp(interp);
    interp.oo.chain_memo.clear();
    interp.oo.chain_memo_priv.clear();
    interp.oo.class_chain_memo.clear();
    interp.oo.class_chain_memo_priv.clear();
    interp.oo.obj_cache = None;
    interp.oo.my_cache = [None, None];
    interp.oo.key_memo.borrow_mut().clear();
    let move_cmd = |interp: &mut Interp, old_key: &str, new_key: &str| {
        for ov in [old_key.to_string(), canon(old_key)] {
            if let Some(func) = interp.commands.remove(&ov) {
                for nv in [new_key.to_string(), canon(new_key)] {
                    if interp.commands.insert(nv.clone(), func.clone()).is_none() {
                        interp.note_new_command(&nv);
                    }
                    if let Some(c) = interp.command_categories.remove(&ov).clone() {
                        interp.command_categories.insert(nv.clone(), c);
                    }
                    if let Some(m) = interp.command_meta.remove(&ov).clone() {
                        interp.command_meta.insert(nv, m);
                    }
                    break;
                }
                break;
            }
        }
        let oo_old_c = canon(old_key);
        let oo_new_c = canon(new_key);
        for owner in interp.oo.my_commands.values_mut() {
            if *owner == oo_old_c {
                *owner = oo_new_c.clone();
            }
        }
        {
            let old_id = interp.oo.interner.borrow().lookup(oo_old_c.as_str());
            if let Some(old_id) = old_id {
                let new_id = interp.oo.intern_name(oo_new_c.as_str());
                if let Some(p) = interp.oo.creation_order.iter_mut().find(|k| **k == old_id) {
                    *p = new_id;
                }
            }
        }
    };
    if let Some(o) = interp.oo.objects.remove(oo_old.as_str()) {
        let ns_id = o.ns;
        if oo_new.as_str() == interp.oo.name_of(ns_id) {
            interp.oo.ns_to_owner.remove(&ns_id);
        } else {
            let nk = interp.oo.intern_name(oo_new.as_str());
            interp.oo.ns_to_owner.insert(ns_id, nk);
        }
        interp.oo.objects.insert(oo_new.as_str(), o);
        move_cmd(interp, old_key, new_key);
        return Ok(());
    }
    if let Some(c) = interp.oo.classes.remove(&oo_old) {
        let ns_id = c.ns;
        let old_cls = interp.oo.intern_name(oo_old.as_str());
        let new_cls = interp.oo.intern_name(oo_new.as_str());
        interp.oo.ns_to_owner.insert(ns_id, new_cls);
        for o in interp.oo.objects.values_mut() {
            if o.class == old_cls {
                o.class = new_cls;
            }
        }
        for cl in interp.oo.classes.values_mut() {
            for s in cl.superclasses.iter_mut() {
                if s == &oo_old {
                    *s = oo_new.clone();
                }
            }
            for m in cl.mixins.iter_mut() {
                if m == &oo_old {
                    *m = oo_new.clone();
                }
            }
        }
        interp.oo.classes.insert(oo_new, c);
        move_cmd(interp, old_key, new_key);
        return Ok(());
    }
    Ok(())
}

// ── oo::copy ───────────────────────────────────────────────────────────

extern "Rust" fn cmd_oo_copy(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 || args.len() > 4 {
        return Err(Error::wrong_args_with_usage(
            "oo::copy",
            2,
            args.len(),
            "sourceName ?targetName? ?targetNamespace?",
        ));
    }
    let src_typed = args[1].as_str().to_string();
    let src = match resolve_object_key(interp, &src_typed) {
        Some(k) if interp.oo.objects.contains_key(k) || interp.oo.classes.contains_key(k) => k,
        _ => return Err(does_not_refer!(interp, true, &src_typed)),
    };
    let is_class_src = interp.oo.classes.contains_key(src);
    let (target_typed, full, ns_override) = if args.len() == 4 {
        let name = args[2].as_str().to_string();
        let ns = args[3].as_str().to_string();
        // D-42④：tclsh 语义——targetNamespace 必须不存在（存在即报），
        // 作为副本的**底层命名空间**；命令落在当前 ns。
        let canon_ns = if ns.starts_with("::") { ns.clone() } else { format!("::{}", ns) };
        if interp.ns_exists(&canon_ns) {
            return Err(Error::Msg(format!(
                "{} refers to an existing namespace",
                ns
            )));
        }
        let full = qualify(&interp.current_namespace, &name);
        (name, full, Some(canon_ns))
    } else if args.len() == 3 {
        let name = args[2].as_str().to_string();
        let full = qualify(&interp.current_namespace, &name);
        (name, full, None)
    } else {
        interp.oo.next_obj_id += 1;
        let name = format!("::oo::Obj{}", interp.oo.next_obj_id);
        (name.clone(), name, None)
    };
    ensure_parent_namespaces(interp, &full);
    if command_exists_any(interp, &full) {
        super::list::set_error_code(interp, "TCL OO OVERWRITE_OBJECT");
        return Err(Error::Msg(format!(
            "can't create object \"{}\": command already exists with that name",
            target_typed
        )));
    }

    // D-42③：类源也复制（方法/变量/constructor/destructor/mixins/
    // superclasses 全 clone；不迁移实例与子类关系）。D-42④：三参形
    // 的副本底层 ns = targetNamespace（新建），命令在当前 ns。
    if is_class_src {
        let mut c = interp.oo.classes.get(src).cloned().unwrap_or_default();
        interp.oo.next_obj_id += 1;
        let new_ns = ns_override.unwrap_or_else(|| format!("::oo::Obj{}", interp.oo.next_obj_id));
        c.ns = interp.oo.intern_name(new_ns.as_str());
        // tclOO.c：指定 ns 的分配路径也 `++nsCount` 记 epoch（与 ObjN
        // 名同计数器，指定名只是不渲染 ObjN 后缀）。
        c.epoch = interp.oo.next_obj_id;
        interp.oo.classes.insert(full.clone(), c);
        let child = interp.oo.intern_name(full.as_str());
        interp.oo.creation_order.push(child);
        bump_mutation_stamp(interp);
        attach_object(interp, &full, &new_ns, true);
        return Ok(Value::from_str(&full));
    }
    let (source, ns) = {
        let o = interp.oo.objects.get(src).expect("oo::copy source exists");
        (o.clone(), interp.oo.name_of(o.ns))
    };
    interp.oo.next_obj_id += 1;
    let new_ns = ns_override.unwrap_or_else(|| format!("::oo::Obj{}", interp.oo.next_obj_id));
    let mut copy = source.clone();
    copy.ns = interp.oo.intern_name(new_ns.as_str());
    copy.epoch = interp.oo.next_obj_id;
    interp.oo.objects.insert(full.as_str(), copy);
    bump_mutation_stamp(interp);
    attach_object(interp, &full, &new_ns, true);

    // Copy namespace variables.
    let src_prefix = format!("{}::", ns.trim_start_matches(':'));
    let dst_prefix = format!("{}::", new_ns.trim_start_matches(':'));
    // D1 步骤 1/3：复制枚举经 arena（global_entries_with_prefix——镜像
    // 值词在 release 下可滞后于原地覆写，值读必须走 arena）；枚举序 =
    // arena 插入序（与旧映射迭代序不同源——judge 语料钉形验证）。数
    // 组位经 global_mark_array（flag-only），元素的值从源子表逐键复制
    // （插入序 = 源子表序——与旧平键复制面的元素序逐字同；计数随复
    // 制经元素写入的计数位点自然长成）。
    let moving: Vec<(String, Value)> = interp.global_entries_with_prefix(&src_prefix);
    for (k, v) in moving {
        let new_key = format!("{}{}", dst_prefix, &k[src_prefix.len()..]);
        let is_array = interp.global_is_array(&k);
        interp.global_insert(new_key.clone(), v);
        if is_array {
            interp.global_mark_array(&new_key, None);
            let elems: Vec<(String, Value)> = interp
                .var_arena
                .root()
                .get(&k)
                .and_then(|v| v.elements())
                .map(|t| {
                    t.order_entries()
                        .filter(|(_, ev)| ev.has_value())
                        .map(|(ek, ev)| (ek.to_string(), ev.value.clone()))
                        .collect()
                })
                .unwrap_or_default();
            for (idx, ev) in elems {
                interp.global_insert(format!("{new_key}({idx})"), ev);
            }
        }
    }

    // `<cloned>` hook on the copy, with the source name as the sole argument.
    let chain = Rc::new(build_chain(interp, &full, "<cloned>", true));
    if !chain.is_empty() {
        let key_id = interp.oo.intern_name(&full);
        let method_id = interp.oo.intern_name("<cloned>");
        let r = exec_chain_entry(
            interp,
            key_id,
            method_id,
            0,
            &chain,
            &[Value::from_str(&src)],
            &target_typed,
            &Value::from_str(&target_typed),
            false,
        );
        if let Err(e) = r {
            detach_object(interp, &full, &new_ns, false);
            return Err(e);
        }
    }
    Ok(Value::from_str(&full))
}

// ── info object / info class ───────────────────────────────────────────

const OBJECT_SUBCMDS: &[&str] = &[
    "call", "class", "creationid", "definition", "filters", "forward", "isa", "methods", "methodtype",
    "mixins", "namespace", "variables", "vars",
];

const CLASS_SUBCMDS: &[&str] = &[
    "call", "constructor", "definition", "definitionnamespace", "destructor", "filters", "forward", "instances",
    "methods", "methodtype", "mixins", "properties", "subclasses", "superclasses", "variables",
];

pub(crate) extern "Rust" fn cmd_info_entry(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() >= 2 {
        match args[1].as_str() {
            "object" | "o" | "ob" | "obj" | "obje" | "objec" => return info_object(interp, args, "info object"),
            "class" => return info_class(interp, args, "info class"),
            _ => {}
        }
    }
    misc::cmd_info(interp, args)
}

fn unknown_sub_error(word: &str, list: &[&str]) -> Error {
    Error::Msg(format!(
        "unknown or ambiguous subcommand \"{}\": must be {}",
        word,
        render_or_list_oxford(&list.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    ))
}

fn resolve_object_arg(interp: &mut Interp, typed: &str) -> std::result::Result<String, Error> {
    resolve_object_key(interp, typed)
        .map(|k| k.to_string())
        .ok_or_else(|| does_not_refer!(interp, true, typed))
}

/// 对象/类的 creation epoch（`info object creationid`）。0 只会出现在
/// 非法键上——调用方先做对象解析。
fn object_epoch(interp: &Interp, key: &str) -> usize {
    if let Some(o) = interp.oo.objects.get(key) {
        o.epoch
    } else if let Some(c) = interp.oo.classes.get(key) {
        c.epoch
    } else {
        0
    }
}

fn methods_listing(
    interp: &Interp,
    key: &str,
    all: bool,
    private: bool,
) -> Value {
    // tclsh's core classes have a fixed internal method table; the
    // listing order for -private/-all -private is part of the probe
    // surface (oo-18.4), and createWithNamespace/unknown are core
    // builtins not modelled as MethodDefs.
    if key == "::oo::object" && private {
        let names: &[&str] = if all {
            &["<cloned>", "create", "createWithNamespace", "destroy", "eval", "new",
              "unknown", "variable", "varname"]
        } else {
            &["unknown", "eval", "varname", "variable", "destroy", "<cloned>"]
        };
        return Value::from_list(&names.iter().map(|n| Value::from_str(n)).collect::<Vec<_>>());
    }
    let mut names: Vec<String> = Vec::new();
    if all {
        for (name, entry) in full_walk(interp, key) {
            if (entry.def.exported || private) && !names.contains(&name) {
                names.push(name);
            }
        }
    } else {
        let table: Vec<(String, bool)> = match interp.oo.objects.get(key) {
            Some(o) => o.methods().iter().map(|(n, d)| (n.clone(), d.exported)).collect(),
            None => match interp.oo.classes.get(key) {
                Some(c) => c.obj_methods.iter().map(|(n, d)| (n.clone(), d.exported)).collect(),
                None => vec![],
            },
        };
        for (name, exported) in table {
            if (exported || private) && !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names.sort();
    names.dedup();
    Value::from_list(&names.iter().map(|n| Value::from_str(n)).collect::<Vec<_>>())
}

/// Instance-method names of a class (own, or the full chain with `-all`).
fn class_methods_listing(
    interp: &Interp,
    key: &str,
    all: bool,
    private: bool,
    local_private: bool,
) -> Value {
    if key == "::oo::object" && private && !local_private {
        let names: &[&str] = &["unknown", "eval", "varname", "variable", "destroy", "<cloned>"];
        return Value::from_list(&names.iter().map(|n| Value::from_str(n)).collect::<Vec<_>>());
    }
    let mut names: Vec<String> = Vec::new();
    let mut hidden: std::collections::HashSet<String> = std::collections::HashSet::new();
    if local_private {
        // -localprivate：仅本类自己的私有方法（tclsh 语义）。
        if let Some(cls) = interp.oo.classes.get(key) {
            for (name, def) in &cls.methods {
                if !def.exported {
                    names.push(name.clone());
                }
            }
        }
    } else if all {
        // -all：链上每类的 mixin 方法一并计入（build_chain 同款遍历）；
        // hidden（unexport 继承实现）排除。
        let mut classes: Vec<String> = Vec::new();
        for c in linearize(interp, key) {
            if let Some(cls) = interp.oo.classes.get(&c) {
                for h in &cls.hidden {
                    hidden.insert(h.clone());
                }
                for mx in &cls.mixins {
                    for c2 in linearize(interp, mx) {
                        if !classes.contains(&c2) {
                            classes.push(c2.clone());
                        }
                    }
                }
            }
            if !classes.contains(&c) {
                classes.push(c.clone());
            }
            // tclsh 的 oo::Slot 是 listing 链截断点：穿过 Slot 的继承
            // 不再计入 oo::object 的方法（2026-11-15 实测：Slot -all =
            // 自有 3 个；Y(super oo::Slot) -all 同样无 destroy；而
            // Z(super oo::object) 有 destroy）。
            if c == "::oo::Slot" {
                break;
            }
        }
        for c in classes {
            if let Some(cls) = interp.oo.classes.get(&c) {
                for (name, def) in &cls.methods {
                    if (def.exported || private) && !hidden.contains(name) && !names.contains(name) {
                        names.push(name.clone());
                    }
                }
            }
        }
        names.sort();
    } else {
        // plain（无 -all）：自有方法表按 **Tcl 哈希序** 迭代（tclsh
        // sl1 = `-clear -append -set`，非排序非定义序——方法名尾名
        // 重放，定义序为插入序），可见性过滤后直接产出。
        let own: Vec<String> = interp
            .oo
            .classes
            .get(key)
            .map(|cl| cl.methods.iter().map(|(n, _)| n.clone()).collect())
            .unwrap_or_default();
        let chain_hidden = interp
            .oo
            .classes
            .get(key)
            .map(|cl| cl.hidden.clone())
            .unwrap_or_default();
        for name in crate::interp::tclhash::tcl_order(own.iter().map(|n| n.as_str())) {
            let name = name.to_string();
            let exported = interp
                .oo
                .classes
                .get(key)
                .and_then(|cl| cl.methods.iter().find(|(n, _)| *n == name))
                .map(|(_, d)| d.exported)
                .unwrap_or(false);
            if (exported || private)
                && !chain_hidden.iter().any(|h| h == &name)
                && !names.contains(&name)
            {
                names.push(name);
            }
        }
    }
    names.dedup();
    Value::from_list(&names.iter().map(|n| Value::from_str(n)).collect::<Vec<_>>())
}

/// One `{call kind method owner kind}` element of an `info object call` /
/// `info class call` chain (tclsh 8.6 oo-call-1.x/2.x).  rtcl stores
/// `filter` declarations without executing them, but the descriptor still
/// lists them: each declared filter contributes a `filter` entry naming
/// the class that defines the filter method, followed by the `method`
/// entry for the method itself.  A name with no exported definition falls
/// through to the `::oo::object` core `unknown` dispatcher, which tclsh
/// reports as owner `::oo::object` with kind `{core method: "unknown"}`;
/// likewise core dispatchers report `{core method: "destroy"}` &c.
fn call_chain_item(kind: &str, name: &str, owner: &str, detail: &str) -> Value {
    Value::from_list(&[
        Value::from_str(kind),
        Value::from_str(name),
        Value::from_str(owner),
        // tclsh appends the raw string (`core method: "destroy"`); the
        // braces seen in `puts` output are the enclosing list's quoting,
        // so they must NOT be part of the element value.
        Value::from_str(detail),
    ])
}

/// The 4th descriptor word for a chain entry: `method` for Tcl/forward
/// bodies, `core method: "B"` for a core behaviour B.
fn call_entry_detail(def: &MethodDef) -> String {
    match &def.kind {
        MethodKind::Builtin(b) => format!("core method: \"{}\"", b),
        _ => "method".to_string(),
    }
}

fn call_unknown_item() -> Value {
    call_chain_item(
        "unknown",
        "unknown",
        "::oo::object",
        "core method: \"unknown\"",
    )
}

fn owner_word(interp: &Interp, owner: &Owner) -> &'static str {
    match owner {
        Owner::Object => "object",
        Owner::Class(cid) => interp.oo.name_of(*cid),
    }
}

/// Instance-method chain of class `key` (`info class call`): the class's
/// own mixins, then the superclass chain with each class's mixins
/// interleaved — the walk instances use minus the per-object tables.
/// `unexport` hiding applies (an unexported name resolves to nothing).
fn class_call_chain(interp: &Interp, key: &str, method: &str) -> Vec<ChainEntry> {
    let mut out: Vec<ChainEntry> = Vec::new();
    let mut hidden: HashSet<String> = HashSet::new();
    if let Some(cls) = interp.oo.classes.get(key) {
        for m in &cls.mixins {
            for c in linearize(interp, m) {
                push_class_entry(interp, &c, method, false, &mut hidden, &mut out);
            }
        }
    }
    for c in linearize(interp, key) {
        let mixins = interp.oo.classes.get(&c).map(|x| x.mixins.clone()).unwrap_or_default();
        for mx in &mixins {
            for c2 in linearize(interp, mx) {
                push_class_entry(interp, &c2, method, false, &mut hidden, &mut out);
            }
        }
        push_class_entry(interp, &c, method, false, &mut hidden, &mut out);
    }
    out
}

/// `filter` names that apply to method calls on `key`, in the order the
/// chain walks the declaring classes (declaration order within a class).
fn call_filter_names(interp: &Interp, key: &str, class_instance: bool) -> Vec<String> {
    fn add_chain(interp: &Interp, class: &str, order: &mut Vec<String>) {
        for c in linearize(interp, class) {
            if !order.contains(&c) {
                order.push(c);
            }
        }
    }
    let mut order: Vec<String> = Vec::new();
    if class_instance {
        if let Some(cls) = interp.oo.classes.get(key) {
            for m in &cls.mixins {
                add_chain(interp, m, &mut order);
            }
        }
        for c in linearize(interp, key) {
            for mx in interp.oo.classes.get(&c).map(|x| x.mixins.clone()).unwrap_or_default() {
                add_chain(interp, &mx, &mut order);
            }
            if !order.iter().any(|x| x == &c) {
                order.push(c);
            }
        }
    } else if let Some(obj) = interp.oo.objects.get(key) {
        for m in obj.mixins() {
            add_chain(interp, m, &mut order);
        }
        for c in linearize(interp, interp.oo.name_of(obj.class)) {
            for mx in interp.oo.classes.get(&c).map(|x| x.mixins.clone()).unwrap_or_default() {
                add_chain(interp, &mx, &mut order);
            }
            if !order.iter().any(|x| x == &c) {
                order.push(c);
            }
        }
    } else if let Some(cls) = interp.oo.classes.get(key) {
        for m in &cls.obj_mixins {
            add_chain(interp, m, &mut order);
        }
        for c in linearize(interp, "::oo::class") {
            for mx in interp.oo.classes.get(&c).map(|x| x.mixins.clone()).unwrap_or_default() {
                add_chain(interp, &mx, &mut order);
            }
            if !order.iter().any(|x| x == &c) {
                order.push(c);
            }
        }
    }
    let mut names: Vec<String> = Vec::new();
    for c in order {
        if let Some(cls) = interp.oo.classes.get(&c) {
            for f in &cls.filters {
                if !names.contains(f) {
                    names.push(f.clone());
                }
            }
        }
    }
    names
}

/// The full `info object call` / `info class call` descriptor list for
/// `method` as seen from `key` (`class_instance` selects the instance
/// chain of a class over the class-as-object chain).
fn call_chain_desc(interp: &Interp, key: &str, method: &str, class_instance: bool) -> Value {
    let chain_of = |name: &str| -> Vec<ChainEntry> {
        if class_instance {
            class_call_chain(interp, key, name)
        } else {
            build_chain(interp, key, name, false)
        }
    };
    let mut items: Vec<Value> = Vec::new();
    for fname in call_filter_names(interp, key, class_instance) {
        if let Some(e) = chain_of(&fname).first() {
            items.push(call_chain_item(
                "filter",
                &fname,
                owner_word(interp, &e.owner),
                &call_entry_detail(&e.def),
            ));
        }
    }
    match chain_of(method).first() {
        Some(e) => items.push(call_chain_item(
            "method",
            method,
            owner_word(interp, &e.owner),
            &call_entry_detail(&e.def),
        )),
        None => items.push(call_unknown_item()),
    }
    Value::from_list(&items)
}

/// Definition of a method looked up on an object's dispatch chain.
fn object_method_def(interp: &Interp, key: &str, method: &str) -> Option<MethodDef> {
    // methodtype/definition/forward 的对象侧只看**对象自有**方法表
    // （mt-b1-m/mt-b1-destroy/x4-x6/x11：继承面一律 `unknown method`）。
    interp.oo.objects.get(key).and_then(|o| {
        o.methods()
            .iter()
            .find(|(n, _)| n == method)
            .map(|(_, d)| d.clone())
    })
}

/// methodtype/definition/forward 的类侧：只查**自有**方法表（含核心
/// 方法——mt8/mt9 的 `core method: "…"` 形依赖此处不跳过 Builtin）。
fn own_class_method_def(interp: &Interp, class_key: &str, method: &str) -> Option<MethodDef> {
    interp.oo.classes.get(class_key).and_then(|cl| {
        cl.methods
            .iter()
            .find(|(n, _)| n == method)
            .map(|(_, d)| d.clone())
    })
}

/// Definition of an instance method of `class_key` (its own table, then
/// the linearized superclass chain) — dispatch-side helper (skips core
/// builtins, which never enter the executable chain).
fn class_method_def(interp: &Interp, class_key: &str, method: &str) -> Option<MethodDef> {
    for c in linearize(interp, class_key) {
        if let Some((_, def)) = interp
            .oo
            .classes
            .get(&c)
            .and_then(|cl| cl.methods.iter().find(|(n, _)| n == method))
        {
            if !matches!(def.kind, MethodKind::Builtin(_)) {
                return Some(def.clone());
            }
        }
    }
    None
}

fn method_def_value(interp: &Interp, def: &MethodDef) -> Value {
    let params: Vec<Value> = def
        .params
        .iter()
        .map(|(name, default)| match default {
            Some(d) => Value::from_list(&[Value::from_str(name), Value::from_str(d)]),
            None => Value::from_str(name),
        })
        .collect();
    Value::from_list(&[
        Value::from_list(&params),
        Value::from_str(interp.oo.name_of(def.body)),
    ])
}

/// usage 前缀拼接：`info class` + sub → "info class forward"；
/// `::oo::InfoClass::forward`（自带 sub 尾）→ 原样（di8：不重复）。
fn usage_of(prefix: &str, sub: &str) -> String {
    if prefix.ends_with(sub) {
        prefix.to_string()
    } else {
        format!("{} {}", prefix, sub)
    }
}

/// methodtype 的结果值：自有核心方法 = `core method: "<name>"`（mt8/
/// mt9 oracle 形），其余按 method_def_type。
fn method_type_value(def: &MethodDef) -> Value {
    if let MethodKind::Builtin(n) = def.kind {
        return Value::from_str(&format!("core method: \"{}\"", n));
    }
    Value::from_str(method_def_type(def))
}

/// forward 的目标词列表（fw2 = `::set k` / fw5 = `::set q`）；非
/// forward 定义在此不可达（forward 子命令只认自有 forward 名——其余
/// 名在 miss 路径已报错，plain/ctor/dtor 类名字不会进这里——防御性
/// 回退到 method_def_value）。
fn method_forward_words(interp: &Interp, def: &MethodDef) -> Value {
    if let MethodKind::Forward { cmd, prefix } = &def.kind {
        let mut words = vec![Value::from_str(cmd)];
        words.extend(prefix.iter().map(|w| Value::from_str(w)));
        return Value::from_list(&words);
    }
    method_def_value(interp, def)
}

fn method_def_type(def: &MethodDef) -> &'static str {
    match def.kind {
        MethodKind::Tcl => "method",
        // 自有核心方法的 methodtype 形（mt8/mt9 oracle）：`core method:
        // "destroy"` / `core method: "create"`——由调用方拼名字，此处
        // 标记种类。
        MethodKind::Builtin(_) => "core method",
        MethodKind::Forward { .. } => "forward",
    }
}

fn info_object(interp: &mut Interp, args: &[Value], prefix: &str) -> Result<Value> {
    if args.len() < 3 {
        return Err(Error::wrong_args_with_usage(
            prefix,
            3,
            args.len(),
            "subcommand ?arg ...?",
        ));
    }
    let word = args[2].as_str();
    let sub = match resolve_sub(word, OBJECT_SUBCMDS) {
        Some(s) => s,
        None => return Err(unknown_sub_error(word, OBJECT_SUBCMDS)),
    };
    match sub {
        "namespace" | "class" | "methods" | "mixins" | "vars" | "variables" => {
            if args.len() != 4 && !(sub == "methods" && args.len() >= 4) {
                return Err(Error::wrong_args_with_usage(
                    usage_of(prefix, sub),
                    4,
                    args.len(),
                    "objName",
                ));
            }
            let typed = args[3].as_str();
            let key = resolve_object_arg(interp, typed)?;
            match sub {
                "namespace" => Ok(Value::from_str(object_ns_of(interp, &key))),
                "class" => Ok(Value::from_str(&object_class_of(interp, &key))),
                "methods" => {
                    let mut all = false;
                    let mut private = false;
                    for flag in &args[4..] {
                        match flag.as_str() {
                            "-all" => all = true,
                            "-private" => private = true,
                            "-localprivate" => private = true,
                            _ => {
                                return Err(Error::Msg(format!(
                                    "bad option \"{}\": must be -all, -localprivate, or -private",
                                    flag.as_str()
                                )))
                            }
                        }
                    }
                    Ok(methods_listing(interp, &key, all, private))
                }
                "mixins" => {
                    let m = if let Some(o) = interp.oo.objects.get(key.as_str()) {
                        o.mixins().to_vec()
                    } else if let Some(c) = interp.oo.classes.get(&key) {
                        c.obj_mixins.clone()
                    } else {
                        vec![]
                    };
                    Ok(Value::from_list(&m.iter().map(|v| Value::from_str(v)).collect::<Vec<_>>()))
                }
                _ => {
                    // vars / variables: names in the object namespace.
                    let ns = object_ns_of(interp, &key);
                    let prefix = format!("{}::", ns.trim_start_matches(':'));
                    // D1 步骤 1：枚举经 arena 前缀扫描（值条目域同旧
                    // globals.keys()；序不承载语义——names 随后与 ns 表
                    // 并集去重）。
                    let mut names: Vec<String> = interp
                        .var_arena
                        .root()
                        .keys_with_prefix(&prefix)
                        .into_iter()
                        .map(|k| {
                            k[prefix.len()..].split('(').next().unwrap_or("").to_string()
                        })
                        .filter(|n| !n.is_empty())
                        .collect();
                    if let Some(nsi) = interp.namespaces.get(ns) {
                        for v in &nsi.variables {
                            let ns_prefix = format!("{}::", ns.trim_start_matches(':'));
                            let tail = v.strip_prefix(&ns_prefix);
                            if let Some(t) = tail {
                                if !names.iter().any(|n| n == t) {
                                    names.push(t.to_string());
                                }
                            }
                        }
                    }
                    names.sort();
                    names.dedup();
                    Ok(Value::from_list(&names.iter().map(|n| Value::from_str(n)).collect::<Vec<_>>()))
                }
            }
        }
        "creationid" => {
            // TIP500：`info object creationid objName`—— creationEpoch
            // 与 ObjN 命名同计数器（tclOO.c AllocateObject），errorInfo
            // 面：缺失 → `X does not refer to an object`（oo-16.17），
            // 元数 → `info object creationid objName`（oo-16.18/18.1）。
            if args.len() != 4 {
                return Err(Error::wrong_args_with_usage(
                    &usage_of(prefix, "creationid"),
                    4,
                    args.len(),
                    "objName",
                ));
            }
            let typed = args[3].as_str();
            let key = resolve_object_arg(interp, typed)?;
            Ok(Value::from_str(&object_epoch(interp, &key).to_string()))
        }
        "isa" => {
            if args.len() < 5 {
                return Err(Error::wrong_args_with_usage(
                    &format!("{} isa", prefix),
                    5,
                    args.len(),
                    "category objName ?arg ...?",
                ));
            }
            let cat = args[3].as_str();
            const ISA_CATS: &[&str] = &["class", "metaclass", "mixin", "object", "typeof"];
            let category = match resolve_sub(cat, ISA_CATS) {
                Some(c) => c,
                None => {
                    return Err(Error::Msg(format!(
                        "bad category \"{}\": must be {}",
                        cat,
                        render_or_list_oxford(&ISA_CATS.iter().map(|s| s.to_string()).collect::<Vec<_>>())
                    )))
                }
            };
            let (min_args, usage) = match category {
                "mixin" => (6usize, "objName className"),
                "typeof" => (6usize, "objName className"),
                _ => (5usize, "objName"),
            };
            if args.len() != min_args {
                return Err(Error::wrong_args_with_usage(
                    format!("{} {}", usage_of(prefix, "isa"), category),
                    min_args,
                    args.len(),
                    usage,
                ));
            }
            let typed = args[4].as_str();
            // D-43①：缺失名 → 0（tclsh 不报错）。
            let key = match resolve_object_key(interp, typed) {
                Some(k) => k.to_string(),
                None => return Ok(Value::from_str("0")),
            };
            let result = match category {
                "class" => interp.oo.classes.contains_key(&key),
                "object" => interp.oo.objects.contains_key(key.as_str()) || interp.oo.classes.contains_key(&key),
                "metaclass" => {
                    key == "::oo::class"
                        || interp
                            .oo
                            .classes
                            .contains_key(&key)
                            && linearize(interp, &key).iter().any(|c| c == "::oo::class")
                }
                "mixin" => {
                    let arg = args[5].as_str().to_string();
                    let target = resolve_object_key(interp, &arg);
                    match target {
                        Some(t) => {
                            let mixins = if let Some(o) = interp.oo.objects.get(key.as_str()) {
                                o.mixins().to_vec()
                            } else if let Some(c) = interp.oo.classes.get(&key) {
                                c.obj_mixins.clone()
                            } else {
                                vec![]
                            };
                            mixins.iter().any(|m| m.as_str() == t)
                        }
                        None => false,
                    }
                }
                "typeof" => {
                    let arg = args[5].as_str().to_string();
                    let target = resolve_object_key(interp, &arg);
                    match target {
                        Some(t) => chain_contains(interp, &key, t),
                        None => false,
                    }
                }
                _ => false,
            };
            Ok(Value::from_bool(result))
        }
        // D-43⑦（部分）：object filters = 对象级 filter 名单。
        "filters" => {
            if args.len() != 4 {
                return Err(Error::wrong_args_with_usage(
                    &usage_of(prefix, "filters"),
                    4,
                    args.len(),
                    "objName",
                ));
            }
            let key = resolve_object_key(interp, args[3].as_str())
                .ok_or_else(|| does_not_refer!(interp, true, args[3].as_str()))?;
            let items = interp
                .oo
                .objects
                .get(key)
                .map(|o| o.filters().to_vec())
                .unwrap_or_default();
            Ok(Value::from_list(&items.iter().map(|v| Value::from_str(v)).collect::<Vec<_>>()))
        }
        "call" => {
            // tclsh 8.6 `info object call objName methodName`: exactly two
            // arguments, and the arity error names that usage before any
            // object lookup happens (oo-call-1.14..1.16).  An unresolvable
            // name is "does not refer to an object" (oo-call-1.17).
            if args.len() != 5 {
                return Err(Error::wrong_args_with_usage(
                    &usage_of(prefix, "call"),
                    3,
                    args.len(),
                    "objName methodName",
                ));
            }
            let typed = args[3].as_str();
            let key = resolve_object_key(interp, typed).ok_or_else(|| {
                // tclsh pairs the message with errorCode
                // `TCL LOOKUP OBJECT <name>`.
                super::list::set_error_code(interp, &format!("TCL LOOKUP OBJECT {}", typed));
                does_not_refer!(interp, true, typed)
            })?;
            Ok(call_chain_desc(interp, key, args[4].as_str(), false))
        }
        "methodtype" | "definition" => {
            if args.len() != 5 {
                return Err(Error::wrong_args_with_usage(
                    usage_of(prefix, sub),
                    5,
                    args.len(),
                    "objName methodName",
                ));
            }
            let key = resolve_object_key(interp, args[3].as_str())
                .ok_or_else(|| does_not_refer!(interp, true, args[3].as_str()))?;
            let name = args[4].as_str();
            match object_method_def(interp, key, name) {
                Some(def) if sub == "methodtype" => {
                    Ok(method_type_value(&def))
                }
                Some(def) => Ok(method_def_value(interp, &def)),
                None => Err(Error::Msg(format!("unknown method \"{}\"", name))),
            }
        }
        // D-43⑦ 新收口：info object forward —— 1 参元数错误（fw4），
        // 命中 forward → 目标词（fw5 = `::set q`），miss → 错误（fw6）。
        "forward" => {
            if args.len() != 5 {
                return Err(Error::wrong_args_with_usage(
                    usage_of(prefix, "forward"),
                    5,
                    args.len(),
                    "objName methodName",
                ));
            }
            let key = resolve_object_key(interp, args[3].as_str())
                .ok_or_else(|| does_not_refer!(interp, true, args[3].as_str()))?;
            let name = args[4].as_str();
            match object_method_def(interp, key, name) {
                Some(def) => Ok(method_forward_words(interp, &def)),
                None => Err(Error::Msg(format!("unknown method \"{}\"", name))),
            }
        }
        _ => Err(unknown_sub_error(word, OBJECT_SUBCMDS)),
    }
}

fn resolve_class_arg(interp: &mut Interp, typed: &str) -> std::result::Result<String, Error> {
    let key = match resolve_object_key(interp, typed) {
        Some(k) => k,
        None => return Err(does_not_refer!(interp, true, typed)),
    };
    if interp.oo.classes.contains_key(key) {
        Ok(key.to_string())
    } else {
        // tclsh（TclOOGetClassFromObj）：存在但不是类 → `"X" is not a
        // class`（带引号；实测 p16，与 info class 全部子命令一致）。
        super::list::set_error_code(interp, &format!("TCL LOOKUP CLASS {typed}"));
        Err(Error::Msg(format!("\"{}\" is not a class", typed)))
    }
}

fn info_class(interp: &mut Interp, args: &[Value], prefix: &str) -> Result<Value> {
    if args.len() < 3 {
        return Err(Error::wrong_args_with_usage(
            prefix,
            3,
            args.len(),
            "subcommand ?arg ...?",
        ));
    }
    let word = args[2].as_str();
    let sub = match resolve_sub(word, CLASS_SUBCMDS) {
        Some(s) => s,
        None => return Err(unknown_sub_error(word, CLASS_SUBCMDS)),
    };
    match sub {
        "properties" => {
            if args.len() < 4 {
                return Err(Error::wrong_args_with_usage(
                    &format!("{} properties", prefix),
                    4,
                    args.len(),
                    "className ?-all|-readable|-writable?",
                ));
            }
            let key = resolve_class_arg(interp, args[3].as_str())?;
            let mut all = false;
            let mut mode = 0u8; // 0 = readable (default), 1 = readable, 2 = writable
            for flag in &args[4..] {
                match flag.as_str() {
                    "-all" => all = true,
                    "-readable" => mode = 1,
                    "-writable" => mode = 2,
                    other => {
                        return Err(Error::Msg(format!(
                            "bad option \"{}\": must be -all, -readable, or -writable",
                            other
                        )))
                    }
                }
            }
            let classes: Vec<String> = if all {
                linearize(interp, &key)
            } else {
                vec![key.clone()]
            };
            let mut out: Vec<String> = Vec::new();
            for c in classes {
                if let Some(cl) = interp.oo.classes.get(&c) {
                    for p in &cl.properties {
                        let ok = match p.kind {
                            PropKind::ReadWrite => true,
                            PropKind::Readable => mode != 2,
                            PropKind::Writable => mode == 2,
                        };
                        if ok {
                            out.push(format!("-{}", p.name));
                        }
                    }
                }
            }
            out.sort();
            out.dedup();
            Ok(Value::from_list(
                &out.iter().map(|s| Value::from_str(s)).collect::<Vec<_>>(),
            ))
        }
        "superclasses" => {
            if args.len() != 4 {
                return Err(Error::wrong_args_with_usage(
                    &usage_of(prefix, "superclasses"),
                    4,
                    args.len(),
                    "className",
                ));
            }
            let key = resolve_class_arg(interp, args[3].as_str())?;
            let supers = interp
                .oo
                .classes
                .get(&key)
                .map(|c| c.superclasses.clone())
                .unwrap_or_default();
            Ok(Value::from_list(&supers.iter().map(|v| Value::from_str(v)).collect::<Vec<_>>()))
        }
        "subclasses" => {
            if args.len() != 4 {
                return Err(Error::wrong_args_with_usage(
                    &format!("{} subclasses", prefix),
                    4,
                    args.len(),
                    "className",
                ));
            }
            let key = resolve_class_arg(interp, args[3].as_str())?;
            // D-43②：直系子类/混入用户（不含自身——linearize 含自身）。
            let mut out: Vec<String> = Vec::new();
            for &kid in &interp.oo.creation_order {
                let kname = interp.oo.name_of(kid);
                if kname == key.as_str() {
                    continue;
                }
                if let Some(c) = interp.oo.classes.get(kname) {
                    if c.superclasses.iter().any(|s| s == &key)
                        || c.mixins.iter().any(|m| m == &key)
                    {
                        out.push(kname.to_string());
                    }
                }
            }
            Ok(Value::from_list(&out.iter().map(|v| Value::from_str(v)).collect::<Vec<_>>()))
        }
        "instances" => {
            if args.len() != 4 {
                return Err(Error::wrong_args_with_usage(
                    &format!("{} instances", prefix),
                    4,
                    args.len(),
                    "className",
                ));
            }
            let key = resolve_class_arg(interp, args[3].as_str())?;
            let mut out: Vec<String> = Vec::new();
            for &kid in &interp.oo.creation_order {
                let kname = interp.oo.name_of(kid);
                // tclsh lists objects whose class is exactly this one, or
                // that carry it as an object mixin.  Class objects count as
                // instances of their metaclass.
                if interp.oo.objects.get(kname).is_some_and(|o| {
                    o.class == interp.oo.intern_name(key.as_str()) || o.mixins().iter().any(|m| *m == key)
                }) {
                    out.push(kname.to_string());
                } else if interp.oo.classes.contains_key(kname) && object_class_of(interp, kname) == key {
                    out.push(kname.to_string());
                }
            }
            Ok(Value::from_list(&out.iter().map(|v| Value::from_str(v)).collect::<Vec<_>>()))
        }
        "methods" => {
            if args.len() < 4 {
                return Err(Error::wrong_args_with_usage(
                    &format!("{} methods", prefix),
                    4,
                    args.len(),
                    "className",
                ));
            }
            let key = resolve_class_arg(interp, args[3].as_str())?;
            let mut all = false;
            let mut private = false;
            let mut local_private = false;
            for flag in &args[4..] {
                match flag.as_str() {
                    "-all" => all = true,
                    "-private" => private = true,
                    "-localprivate" => local_private = true,
                    _ => {
                        return Err(Error::Msg(format!(
                            "bad option \"{}\": must be -all, -localprivate, or -private",
                            flag.as_str()
                        )))
                    }
                }
            }
            Ok(class_methods_listing(interp, &key, all, private, local_private))
        }
        // D-43⑦ 精化（2026-11-15 复测）：constructor/destructor 返回实体
        // ——ctor = {参数列表 体}（ct1 = `{a {b 2}} {set v $a}`），dtor =
        // {体}（ct2 = `my cleanup`）；未定义为空（ct3/ct4/ct5）。
        "definitionnamespace" => {
            // TIP524：`info class definitionnamespace className ?kind?`。
            // 元数（oo-42.5）→ kind（oo-42.4，`gorp` 无横杠也认 kind 名）
            // → 解析（缺失 → does not refer；非类 → "X" is not a class）
            // → 直读本类字段（不沿链——oo::Slot -instance → {}，p6）。
            if args.len() != 4 && args.len() != 5 {
                return Err(Error::wrong_args_with_usage(
                    &usage_of(prefix, "definitionnamespace"),
                    4,
                    args.len(),
                    "className ?kind?",
                ));
            }
            let key = resolve_class_arg(interp, args[3].as_str())?;
            let kind = if args.len() == 5 {
                const KINDS: &[&str] = &["-class", "-instance"];
                match resolve_sub(args[4].as_str(), KINDS) {
                    Some(k) => k,
                    None => {
                        super::list::set_error_code(
                            interp,
                            &format!("TCL LOOKUP INDEX kind {}", args[4].as_str()),
                        );
                        return Err(Error::Msg(format!(
                            "bad kind \"{}\": must be -class or -instance",
                            args[4].as_str()
                        )));
                    }
                }
            } else {
                "-class"
            };
            Ok(
                match interp.oo.classes.get(&key).map(|c| match kind {
                    "-class" => c.defns_class.clone(),
                    _ => c.defns_instance.clone(),
                }) {
                    Some(Some(ns)) => Value::from_str(&ns),
                    _ => Value::empty(),
                },
            )
        }
        "constructor" | "destructor" => {
            if args.len() != 4 {
                return Err(Error::wrong_args_with_usage(
                    usage_of(prefix, sub),
                    4,
                    args.len(),
                    "className",
                ));
            }
            let key = resolve_class_arg(interp, args[3].as_str())?;
            let cls = interp.oo.classes.get(&key);
            // destructor 返回**体字符串**（ct2 = `my cleanup`，非单元素
            // 列表）；constructor = {参数 体} 两元素列表（ct1）。
            if sub == "destructor" {
                return match cls.and_then(|c| c.destructor.as_ref()) {
                    Some(d) => Ok(Value::from_str(interp.oo.name_of(d.body))),
                    None => Ok(Value::empty()),
                };
            }
            let items: Vec<String> = match (sub, cls) {
                ("constructor", Some(c)) => match &c.constructor {
                    // 参数列表逐参渲染（默认值保持 {name default} 形——
                    // ct1 = `{a {b 2}} {set v $a}`，join 会丢默认值）。
                    Some(d) => {
                        let params = Value::from_list(
                            &d.params
                                .iter()
                                .map(|(name, default)| match default {
                                    Some(v) => Value::from_list(&[
                                        Value::from_str(name),
                                        Value::from_str(v),
                                    ]),
                                    None => Value::from_str(name),
                                })
                                .collect::<Vec<_>>(),
                        );
                        vec![params.as_str().to_string(), interp.oo.name_of(d.body).to_string()]
                    }
                    None => vec![],
                },
                _ => vec![],
            };
            Ok(Value::from_list(&items.iter().map(|v| Value::from_str(v)).collect::<Vec<_>>()))
        }
        // D-43⑦ 新收口：`info class forward className methodName` →
        // forward 的目标词列表（fw2 = `::set k`）；1 参 → 元数错误
        // （fw1）；miss（含继承 forward——x1/x7）→ 错误
        // `unknown method "…"`（探针 harness 内层 catch 后消息进 e，
        // 外层码 0——2026-11-15 复核确认为错误形）。
        "forward" => {
            if args.len() != 5 {
                return Err(Error::wrong_args_with_usage(
                    usage_of(prefix, "forward"),
                    5,
                    args.len(),
                    "className methodName",
                ));
            }
            let key = resolve_class_arg(interp, args[3].as_str())?;
            let name = args[4].as_str();
            match own_class_method_def(interp, &key, name) {
                Some(def) => Ok(method_forward_words(interp, &def)),
                None => Err(Error::Msg(format!("unknown method \"{}\"", name))),
            }
        }
        "mixins" | "variables" | "filters" => {
            if args.len() != 4 {
                return Err(Error::wrong_args_with_usage(
                    usage_of(prefix, sub),
                    4,
                    args.len(),
                    "className",
                ));
            }
            let key = resolve_class_arg(interp, args[3].as_str())?;
            let cls = interp.oo.classes.get(&key);
            let items: Vec<String> = match (sub, cls) {
                ("mixins", Some(c)) => c.mixins.clone(),
                ("variables", Some(c)) => (*c.variables).clone(),
                ("filters", Some(c)) => c.filters.clone(),
                _ => vec![],
            };
            Ok(Value::from_list(&items.iter().map(|v| Value::from_str(v)).collect::<Vec<_>>()))
        }
        "call" => {
            // tclsh 8.6 `info class call className methodName` (oo-call-2.8..2.10).
            // The name is resolved as an *object* first — an unknown name
            // says "does not refer to an object" (oo-call-2.11), and an
            // object that is not a class says `is not a class` — both
            // before any method lookup.
            if args.len() != 5 {
                return Err(Error::wrong_args_with_usage(
                    &usage_of(prefix, "call"),
                    3,
                    args.len(),
                    "className methodName",
                ));
            }
            let typed = args[3].as_str();
            let key = resolve_object_key(interp, typed).ok_or_else(|| {
                super::list::set_error_code(interp, &format!("TCL LOOKUP OBJECT {}", typed));
                does_not_refer!(interp, true, typed)
            })?;
            if !interp.oo.classes.contains_key(key) {
                // Not-a-class: `TCL LOOKUP CLASS <name>` accompanies the
                // message.
                super::list::set_error_code(interp, &format!("TCL LOOKUP CLASS {}", typed));
                return Err(Error::Msg(format!("\"{}\" is not a class", typed)));
            }
            Ok(call_chain_desc(interp, key, args[4].as_str(), true))
        }
        "methodtype" | "definition" => {
            if args.len() != 5 {
                return Err(Error::wrong_args_with_usage(
                    usage_of(prefix, sub),
                    5,
                    args.len(),
                    "className methodName",
                ));
            }
            let key = resolve_class_arg(interp, args[3].as_str())?;
            let name = args[4].as_str();
            // methodtype 只看**自有**方法表（含核心方法：mt8/mt9 的
            // `core method: "destroy"/"create"` 形）；继承一律 miss
            // （mt4：B 继承 A 的 forward fw → 错误；q1：继承 plain 同）。
            // definition（ic-def 钉形）与 miss 均为错误 `unknown method`。
            match own_class_method_def(interp, &key, name) {
                Some(def) if sub == "methodtype" => {
                    Ok(method_type_value(&def))
                }
                Some(def) => Ok(method_def_value(interp, &def)),
                None => Err(Error::Msg(format!("unknown method \"{}\"", name))),
            }
        }
        _ => Err(unknown_sub_error(word, CLASS_SUBCMDS)),
    }
}

// ── namespace delete hook ──────────────────────────────────────────────

/// `namespace` wrapper: destroys objects whose namespace (or command name)
/// lives inside any deleted namespace, then delegates.
pub(crate) extern "Rust" fn cmd_namespace_entry(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() >= 3 {
        let word = args[1].as_str();
        let is_delete = word == "delete"
            || ("delete".starts_with(word) && {
                // `d`/`de`/... must not also prefix another ns subcommand.
                const NS_WORDS: &[&str] = &[
                    "children", "code", "current", "delete", "eval", "exists", "export",
                    "forget", "import", "inscope", "origin", "parent", "path", "qualifiers",
                    "similar", "tail", "upvar", "variable", "which",
                ];
                !NS_WORDS.iter().any(|w| *w != "delete" && w.starts_with(word))
            });
        if is_delete {
            let mut victims: Vec<&'static str> = Vec::new();
            for arg in &args[2..] {
                let qualified = qualify(&interp.current_namespace, arg.as_str());
                let cmd_prefix = format!("{}::", qualified);
                for id in interp.oo.creation_order.clone() {
                    let k = interp.oo.name_of(id);
                    if victims.contains(&k) {
                        continue;
                    }
                    let ns = object_ns_of(interp, k);
                    let hit = ns == qualified.as_str()
                        || ns.starts_with(&cmd_prefix)
                        || k == qualified.as_str()
                        || k.starts_with(&cmd_prefix);
                    if hit {
                        victims.push(k);
                    }
                }
            }
            for v in victims {
                let vns = object_ns_of(interp, v);
                interp.ensure_ns_materialized(vns);
                destroy_object(interp, v, true)?;
            }
        }
    }
    super::namespace::cmd_namespace(interp, args)
}

// ── tests ──────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use crate::interp::Interp;

    fn eval(script: &str) -> String {
        let mut interp = Interp::new();
        interp.eval(script).unwrap().as_str().to_string()
    }

    fn eval_err(script: &str) -> String {
        let mut interp = Interp::new();
        interp.eval(script).unwrap_err().to_string()
    }

    #[test]
    fn test_oo_object_create_destroy() {
        assert_eq!(
            eval("set r [list [oo::object create foo]]; foo destroy; lappend r [info commands foo]; set r"),
            "::foo {}"
        );
        assert_eq!(eval("oo::object new"), "::oo::Obj20");
    }

    #[test]
    fn test_oo_9_1_bootstrap_objects() {
        // Obj11-14 property slots, Obj15-19 additional classes.
        assert_eq!(
            eval("list [info object creationid ::oo::configuresupport::readableproperties] [info object creationid ::oo::configuresupport::writableproperties] [info object creationid ::oo::configuresupport::objreadableproperties] [info object creationid ::oo::configuresupport::objwritableproperties]"),
            "11 12 13 14"
        );
        assert_eq!(
            eval("list [info object creationid oo::singleton] [info object creationid oo::SingletonInstance] [info object creationid oo::abstract] [info object creationid oo::configuresupport::configurable] [info object creationid oo::configurable]"),
            "15 16 17 18 19"
        );
        assert_eq!(
            eval("list [info class superclasses oo::singleton] [info class superclasses oo::SingletonInstance] [info class superclasses oo::abstract] [info class superclasses oo::configurable] [info class superclasses oo::configuresupport::configurable]"),
            "::oo::class ::oo::object ::oo::class ::oo::class ::oo::object"
        );
        assert_eq!(eval("llength [info class instances oo::Slot]"), "11");
        assert_eq!(
            eval_err("oo::abstract create A {}; A create x"),
            "unknown method \"create\": must be destroy"
        );
        assert_eq!(
            eval("oo::singleton create S {}; expr {[S new] eq [S new]}"),
            "1"
        );
    }

    #[test]
    fn test_oo_9_1_classvariable() {
        assert_eq!(
            eval("oo::class create Counted {variable number; constructor {} {classvariable count; set number [incr count]}; method report {} {classvariable count; list $number $count}}; set a [Counted new]; set b [Counted new]; list [$a report] [$b report]"),
            "{1 2} {2 2}"
        );
    }

    #[test]
    fn test_oo_9_1_properties() {
        assert_eq!(
            eval("oo::configurable create K {property a -kind readable; property b -kind writable; property c -kind readwrite}; list [info class properties K] [info class properties K -readable] [info class properties K -writable]"),
            "{-a -c} {-a -c} {-b -c}"
        );
        assert_eq!(
            eval("oo::configurable create C {property p}; C create c; set w [c configure -p 1]; list $w [c configure -p] [c configure]"),
            "{} 1 {-p 1}"
        );
        assert_eq!(
            eval("oo::configurable create Q {property p}; Q create q; catch {q configure -q 1} m; set m"),
            "bad property \"-q\": must be -p"
        );
        assert_eq!(
            eval("oo::configurable create G {property x -get {return 9} -set {set ::setv $value}}; G create g; list [g configure -x] [g configure -x 5] $::setv"),
            "9 {} 5"
        );
        assert_eq!(
            eval_err("oo::class create P {property x}"),
            "invalid command name \"property\""
        );
    }

    #[test]
    fn test_oo_class_methods_and_inheritance() {
        assert_eq!(
            eval("oo::class create A {method m {a b} {return \"$a-$b\"}}; A create i; i m x y"),
            "x-y"
        );
        assert_eq!(
            eval_err("oo::class create A {method m {a b} {}}; A create i; i m x"),
            "wrong # args: should be \"i m a b\""
        );
        assert_eq!(
            eval_err("oo::class create A {method pub {} {return 1}; method priv {} {return 2}}; A create i; i nosuch"),
            "unknown method \"nosuch\": must be destroy, priv or pub"
        );
    }

    #[test]
    fn test_oo_inheritance_and_mixin() {
        assert_eq!(
            eval("oo::class create B {method bm {} {return bm}}; oo::class create D {superclass B; method dm {} {return dm}}; D create i; list [i bm] [i dm]"),
            "bm dm"
        );
        assert_eq!(
            eval("oo::class create M {method mm {} {return mm}}; oo::class create C {mixin M; method cc {} {return cc}}; C create i; list [i mm] [i cc]"),
            "mm cc"
        );
        assert_eq!(
            eval("oo::class create M {method who {} {return mixin}}; oo::class create S {method who {} {return class}}; oo::class create U {superclass S; mixin M}; U create i; i who"),
            "mixin"
        );
    }

    #[test]
    fn test_oo_next_and_self() {
        assert_eq!(
            eval("oo::class create A {method m {} {return A}}; oo::class create N {superclass A; method m {} {return \"N<[next]>\"}}; N create i; i m"),
            "N<A>"
        );
        assert_eq!(
            eval("oo::class create A {method m {} {return [self object]}}; A create obj; obj m"),
            "::obj"
        );
    }

    #[test]
    fn test_oo_copy_and_destroy_cascade() {
        assert_eq!(
            eval("oo::class create C {method t {} {return [self object]}}; C create a; oo::copy a b; b t"),
            "::b"
        );
        assert_eq!(
            eval_err("oo::copy"),
            "wrong # args: should be \"oo::copy sourceName ?targetName? ?targetNamespace?\""
        );
        assert_eq!(
            eval("oo::class create B {}; oo::class create D {superclass B}; D create di; B destroy; list [info commands D] [info commands di]"),
            "{} {}"
        );
    }

    #[test]
    fn test_oo_variable_linking() {
        assert_eq!(
            eval("oo::class create V {variable x; constructor {} {set x 5}; method get {} {return $x}}; V create v; v get"),
            "5"
        );
        assert_eq!(
            eval_err("oo::class create W {variable wx; method get {} {return $wx}}; W create w; w get"),
            "can't read \"wx\": no such variable"
        );
    }

    #[test]
    fn test_oo_define_script_frames() {
        let mut interp = Interp::new();
        let r = interp.eval("catch {oo::define oo::object {error foo}} msg; set errorInfo");
        let out = r.unwrap().as_str().to_string();
        assert!(out.contains("(in definition script for class \"::oo::object\" line 1)"), "{out}");
        assert!(out.contains("invoked from within\n\"oo::define oo::object {error foo}\""), "{out}");
    }
}
