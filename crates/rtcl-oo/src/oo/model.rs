use super::*;

/// How a defined method executes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MethodKind {
    Tcl,
    Forward {
        cmd: String,
        prefix: Vec<String>,
    },
    Builtin(&'static str),
    Slot(&'static str),
    SlotAccessor {
        slot: u32,
        word: &'static str,
        which: u8,
    },
    PropAccessor {
        var: String,
        is_getter: bool,
    },
}

/// [`MethodKind::SlotAccessor`] 的面别（Getter/Setter/Resolver）。
pub(crate) const SLOT_GETTER: u8 = 0;
pub(crate) const SLOT_SETTER: u8 = 1;
pub(crate) const SLOT_RESOLVER: u8 = 2;

#[derive(Debug, Clone)]
pub(crate) struct ProcMemoEntry {
    pub(super) vars: Option<Rc<[String]>>,
    pub(super) private: Option<Rc<[(String, usize)]>>,
    pub(super) method: u32,
    pub(super) def: Rc<ProcDef>,
    pub(super) var_specs: Rc<[rtcl_vm::interp::MethodVarSpec]>,
    pub(super) hot_links: std::collections::VecDeque<(u32, Rc<[rtcl_vm::interp::PrelinkEntry]>)>,
    pub(super) last_miss_ns: Option<u32>,
}

/// Hot-links entries kept per [`ProcMemoEntry`].
pub(super) const PROC_HOT_LINKS_MAX: usize = 8;

pub(super) type ProcMemo = std::collections::VecDeque<ProcMemoEntry>;
pub(super) const PROC_MEMO_MAX: usize = 4;

pub(super) type HeadCache = (Value, u32, Value, Value);

/// A method definition (own methods, forwards, constructors, destructors).
#[derive(Debug, Clone)]
pub(crate) struct MethodDef {
    pub params: Rc<[(String, Option<String>)]>,
    pub body: u32,
    pub exported: bool,
    pub private: bool,
    pub kind: MethodKind,
    pub src: Option<(std::rc::Rc<str>, usize)>,
    // perf-lint:expect(PERF003, reason = "interp-local interior mutability behind &self accessors — single-threaded by Interp contract")
    pub proc_memo: Rc<RefCell<ProcMemo>>,
    pub head_cache: RefCell<Option<HeadCache>>,
}

impl MethodDef {
    #[inline]
    pub(super) fn new(
        params: Rc<[(String, Option<String>)]>,
        body: u32,
        exported: bool,
        private: bool,
        kind: MethodKind,
        src: Option<(Rc<str>, usize)>,
    ) -> Self {
        Self {
            params,
            body,
            exported,
            private,
            kind,
            src,
            proc_memo: Rc::new(RefCell::new(std::collections::VecDeque::new())),
            head_cache: RefCell::new(None),
        }
    }
    #[inline]
    pub(super) fn unexported(interp: &Interp, kind: MethodKind) -> Self {
        Self::new(
            Vec::new().into(),
            oo!(interp).empty_id,
            false,
            false,
            kind,
            None,
        )
    }
    #[inline]
    pub(super) fn builtin(interp: &Interp, name: &'static str, exported: bool) -> Self {
        Self::new(
            Vec::new().into(),
            oo!(interp).empty_id,
            exported,
            false,
            MethodKind::Builtin(name),
            None,
        )
    }
    #[inline]
    pub(super) fn tcl(
        params: Vec<(String, Option<String>)>,
        body: u32,
        exported: bool,
        private: bool,
    ) -> Self {
        Self::new(
            params.into(),
            body,
            exported,
            private,
            MethodKind::Tcl,
            None,
        )
    }
    #[inline]
    pub(super) fn forward(
        interp: &Interp,
        cmd: String,
        prefix: Vec<String>,
        exported: bool,
        private: bool,
    ) -> Self {
        Self::new(
            Vec::new().into(),
            oo!(interp).empty_id,
            exported,
            private,
            MethodKind::Forward { cmd, prefix },
            None,
        )
    }
    #[inline]
    pub(super) fn slot(interp: &Interp, n: &'static str, exported: bool) -> Self {
        Self::new(
            Vec::new().into(),
            oo!(interp).empty_id,
            exported,
            false,
            MethodKind::Slot(n),
            None,
        )
    }
    #[inline]
    pub(super) fn slot_accessor(interp: &Interp, slot: u32, word: &'static str, which: u8) -> Self {
        Self::unexported(interp, MethodKind::SlotAccessor { slot, word, which })
    }
    #[inline]
    pub(super) fn slot_forward(interp: &Interp, target: &'static str) -> Self {
        Self::forward(
            interp,
            "my".to_string(),
            vec![target.to_string()],
            false,
            false,
        )
    }
}

// Pointer-identity comparison for optional `Rc` snapshots.
#[inline]
pub(super) fn same_rc_opt<T: ?Sized>(a: &Option<Rc<T>>, b: &Option<Rc<T>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Rc::ptr_eq(a, b),
        _ => false,
    }
}

#[inline]
pub(super) fn new_memo_entry(
    vars: Option<Rc<[String]>>,
    private: Option<Rc<[(String, usize)]>>,
    method: u32,
    def: Rc<ProcDef>,
    var_specs: Rc<[rtcl_vm::interp::MethodVarSpec]>,
    last_miss_ns: Option<u32>,
) -> ProcMemoEntry {
    ProcMemoEntry {
        vars,
        private,
        method,
        def,
        var_specs,
        hot_links: std::collections::VecDeque::new(),
        last_miss_ns,
    }
}

// First-occurrence-order deduplication of strings.
#[inline]
pub(super) fn dedup_in_order(items: Vec<String>) -> Vec<String> {
    items.into_iter().fold(Vec::new(), |mut uniq, item| {
        if !uniq.contains(&item) {
            uniq.push(item);
        }
        uniq
    })
}

/// Whose definition a chain entry comes from.  `variable` linking and `self class` follow this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Owner {
    Object,
    Class(u32),
}

pub(crate) fn oo_method_exit_tag(interp: &Interp) -> Option<String> {
    if !oo_method_frame(interp) {
        return None;
    }
    let st = oo!(interp);
    let a = st.active.last()?;
    let method = st.name_of(a.method);
    match a.chain.get(a.index)?.owner {
        Owner::Class(cid) => {
            let c = st.name_of(cid);
            Some(match method {
                "destructor" => format!("class \"{c}\" destructor"),
                "constructor" => format!("class \"{c}\" constructor"),
                m => format!("class \"{c}\" method \"{m}\""),
            })
        }
        Owner::Object => Some(format!(
            "object \"{}\" method \"{method}\"",
            st.name_of(a.obj)
        )),
    }
}

#[inline]
fn frame_keys_for(interp: &Interp, a: &ActiveMethod) -> Option<(String, &'static str, String)> {
    match a.chain.get(a.index)?.owner {
        Owner::Class(cid) => Some((
            oo!(interp).name_of(a.method).to_string(),
            "class",
            oo!(interp).name_of(cid).to_string(),
        )),
        Owner::Object => Some((
            oo!(interp).name_of(a.method).to_string(),
            "object",
            oo!(interp).name_of(a.obj).to_string(),
        )),
    }
}
#[inline]
pub(crate) fn oo_frame_keys(interp: &Interp) -> Option<(String, &'static str, String)> {
    let st = oo!(interp);
    if !st.define_stack.is_empty() {
        return None;
    }
    let a = st.active.last()?;
    if a.frame_depth + 1 != interp.frames.len() {
        return None;
    }
    frame_keys_for(interp, a)
}
#[inline]
pub(crate) fn oo_frame_keys_at(
    interp: &Interp,
    frames_idx: usize,
) -> Option<(String, &'static str, String)> {
    let st = oo!(interp);
    let a = st
        .active
        .iter()
        .rev()
        .find(|a| a.frame_depth == frames_idx)?;
    frame_keys_for(interp, a)
}
#[inline]
pub(crate) fn oo_method_frame(interp: &Interp) -> bool {
    let st = oo!(interp);
    st.active
        .last()
        .is_some_and(|a| a.frame_depth + 1 == interp.frames.len())
}

/// 摘出 `frames_base` 之上的全部活跃方法语境（挂起边界）。返回底→顶序 的条目，frame_depth 已平移到记录坐标（0 = 记录帧链底）。
pub(crate) fn oo_ctx_suspend(interp: &mut Interp, frames_base: usize) -> Vec<ActiveMethod> {
    let idx = oo!(interp)
        .active
        .iter()
        .rposition(|a| a.frame_depth < frames_base)
        .map_or(0, |i| i + 1);
    let mut moved = oo_mut!(interp).active.split_off(idx);
    for a in &mut moved {
        a.frame_depth -= frames_base;
    }
    moved.reverse();
    moved
}

/// 回放冻结的方法语境（恢复边界）：frame_depth 平移回栈坐标后按原栈序 压回。与 [`Self::oo_ctx_suspend`] 严格成对（终态路径的条目由 coro.rs 以同函数摘出后丢弃）。
pub(crate) fn oo_ctx_resume(interp: &mut Interp, frames_base: usize, entries: Vec<ActiveMethod>) {
    oo_mut!(interp)
        .active
        .extend(entries.into_iter().map(|mut a| {
            a.frame_depth += frames_base;
            a
        }));
}

/// One resolvable link in a method chain.
#[derive(Debug, Clone)]
pub(crate) struct ChainEntry {
    pub owner: Owner,
    pub name: String,
    pub def: MethodDef,
    pub vars: Option<Rc<[String]>>,
    pub internal: bool,
    pub private_vars: Option<Rc<[(String, usize)]>>,
    pub is_filter: bool,
    pub filter_declarer: Option<u32>,
}

impl ChainEntry {
    #[inline]
    pub(super) fn new(
        owner: Owner,
        def: MethodDef,
        name: impl Into<String>,
        vars: Option<Rc<[String]>>,
    ) -> Self {
        Self {
            owner,
            name: name.into(),
            def,
            vars,
            internal: false,
            private_vars: None,
            is_filter: false,
            filter_declarer: None,
        }
    }
}

/// Scope discriminant of a unified resolution-chain cache key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub(crate) enum ChainKind {
    ObjPublic = 0,
    ObjPrivate = 1,
    ClassPublic = 2,
    ClassPrivate = 3,
    Ctor = 4,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct ChainCacheKey {
    pub target: u32,
    pub method: u32,
    pub kind: ChainKind,
    pub ctx: u32,
}

#[derive(Debug, Default, Clone)]
pub(crate) struct OoObjectExtra {
    pub mixins: Vec<String>,
    pub methods: Vec<(String, MethodDef)>,
    pub filters: Vec<String>,
    pub hidden: Vec<String>,
    pub exported_extra: Vec<String>,
    pub mentioned: Vec<String>,
    pub variables: Option<Rc<[String]>>,
    pub private_variables: Vec<String>,
    pub properties: PropertyStorage,
}

#[derive(Debug, Clone)]
pub(crate) struct OoObject {
    pub ns: u32,
    pub class: u32,
    pub epoch: usize,
    pub extra: Option<Box<OoObjectExtra>>,
    pub class_part: Option<Box<ClassPart>>,
}

macro_rules! extra_slice {
    ($name:ident, $field:ident, $ty:ty) => {
        #[inline]
        pub(crate) fn $name(&self) -> &[$ty] {
            self.extra.as_deref().map_or(&[], |e| e.$field.as_slice())
        }
    };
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
    // perf-lint:expect(PERF009, reason = "returns Rc identity for O(1) pointer-eq memo lookup")
    pub(crate) fn variables_opt(&self) -> Option<&Rc<[String]>> {
        self.extra.as_deref().and_then(|e| e.variables.as_ref())
    }

    extra_slice!(mixins, mixins, String);
    extra_slice!(methods, methods, (String, MethodDef));
    extra_slice!(filters, filters, String);
    extra_slice!(hidden, hidden, String);
    extra_slice!(exported_extra, exported_extra, String);
    extra_slice!(private_variables, private_variables, String);

    #[inline]
    pub(crate) fn properties(&self) -> Option<&PropertyStorage> {
        self.extra.as_deref().map(|e| &e.properties)
    }
    #[inline]
    pub(crate) fn is_plain_dispatch(&self) -> bool {
        self.extra.as_deref().map_or(true, |e| {
            e.mixins.is_empty() && e.methods.is_empty() && e.hidden.is_empty()
        })
    }
}

// Convert a `u32` `NameId` into a `perf_guard::SymId` (all IDs are 1-based `NonZeroU32`).
#[inline]
pub(super) fn to_sym_id(id: u32) -> perf_guard::SymId {
    perf_guard::SymId::from_u32(id).expect("valid non-zero OO NameId")
}

#[inline]
pub(super) fn with_oo_name<R>(
    interp: &mut Interp,
    id: u32,
    f: impl FnOnce(&mut Interp, &str) -> R,
) -> R {
    let owned = oo!(interp).name_of(id).to_string();
    if owned.len() <= 64 {
        let mut buf = [0u8; 64];
        buf[..owned.len()].copy_from_slice(owned.as_bytes());
        if let Ok(copied) = core::str::from_utf8(&buf[..owned.len()]) {
            return f(interp, copied);
        }
    }
    f(interp, &owned)
}

#[derive(Debug, Default, Clone)]
pub(crate) struct ClassPart {
    pub delegate: Option<u32>,
    pub superclasses: Vec<String>,
    pub mixins: Vec<String>,
    pub methods: Vec<(String, MethodDef)>,
    pub variables: Rc<[String]>,
    pub hidden: Vec<String>,
    pub mentioned: Vec<String>,
    pub exported_extra: Vec<String>,
    pub constructor: Option<MethodDef>,
    pub destructor: Option<MethodDef>,
    pub filters: Vec<String>,
    pub private_variables: Vec<String>,
    pub abstract_class: bool,
    pub singleton_class: bool,
    pub singleton_instance: Option<String>,
    pub configurable: bool,
    pub properties: PropertyStorage,
    pub defns_class: Option<String>,
    pub defns_instance: Option<String>,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct PropertyStorage {
    pub readable: Vec<String>,
    pub writable: Vec<String>,
}

impl PropertyStorage {
    #[inline]
    pub(crate) fn side(&self, writable: bool) -> &Vec<String> {
        if writable {
            &self.writable
        } else {
            &self.readable
        }
    }

    pub(crate) fn set_list(&mut self, readable: bool, items: Vec<String>) {
        let uniq = dedup_in_order(items);
        if readable {
            self.readable = uniq;
        } else {
            self.writable = uniq;
        }
    }

    pub(crate) fn register(&mut self, name: &str, readable: bool, writable: bool) -> bool {
        let mut changed = false;
        for (side, on) in [
            (&mut self.readable, readable),
            (&mut self.writable, writable),
        ] {
            let present = side.iter().any(|s| s == name);
            if present != on {
                if on {
                    side.push(name.to_string());
                } else {
                    side.retain(|s| s != name);
                }
                changed = true;
            }
        }
        changed
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ActiveMethod {
    pub obj: u32,
    pub method: u32,
    pub chain: Rc<[ChainEntry]>,
    pub index: usize,
    pub frame_depth: usize,
    pub virtual_frame: bool,
    pub chain_invalid: bool,
    pub private_view: bool,
    pub ctx: Option<Owner>,
    pub unknown_chain: bool,
}

/// Target of an open definition script / definition word.
#[derive(Debug, Clone)]
pub(crate) enum DefineTarget {
    Class(String),
    Object(String),
}

#[derive(Debug)]
pub(crate) struct OoCallCache {
    pub ns_sym: perf_guard::SymId,
    pub stamp: u64,
    pub typed: Value,
    pub method: Value,
    pub key: u32,
    pub method_id: u32,
    pub ctx: u32,
    pub chain: Rc<[ChainEntry]>,
}

pub(super) const CHAINS_CACHE_MAX: usize = 4096;
pub(super) const KEYS_CACHE_MAX: usize = 2048;

#[derive(Debug, Default)]
pub(crate) struct OoCaches {
    pub chains: FxMapK<ChainCacheKey, (u64, Rc<[ChainEntry]>)>,
    pub obj_chain_count: usize,
    pub empty_chain: Rc<[ChainEntry]>,
    pub obj_slot: Option<OoCallCache>,
    pub my_slots: [Option<OoCallCache>; 2],
    pub my_slot_next: u8,
    pub keys: RefCell<FxMapK<(u32, u32), (u64, u32)>>,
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

    pub(crate) fn clear_all(&mut self) {
        self.on_detach(None, true);
    }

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
    pub ns_counter: Rc<std::cell::Cell<usize>>,
    pub interner: perf_guard::StringArena,
    pub root_ns_id: u32,
    pub empty_id: u32,
    pub define_private: bool,
    pub define_caller_ns: Option<u32>,
    pub destroying: rtcl_vm::interp::varmap::FxHashedSet<String>,
    pub constructing: rtcl_vm::interp::varmap::FxHashedSet<String>,
    pub torn_down: rtcl_vm::interp::varmap::FxHashedSet<String>,
    pub stillborn: rtcl_vm::interp::varmap::FxHashedSet<String>,
    pub objects: FxMapK<u32, OoObject>,
    pub creation_order: Vec<u32>,
    pub oo_ns_table: rtcl_vm::interp::tclhash::TclTableOwned,
    pub active: Vec<ActiveMethod>,
    pub linked_cmds: std::collections::HashMap<String, Vec<String>>,
    pub args_pool: Vec<Vec<Value>>,
    pub define_stack: Vec<DefineTarget>,
    pub define_deleted: Vec<rtcl_vm::interp::varmap::FxHashedSet<String>>,
    pub define_frame_depths: Vec<usize>,
    pub define_cmd_prefix: Option<String>,
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub my_commands: FxMapK<String, String>,
    pub myclass_commands: FxMapK<String, String>,
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub slot_words: FxMapK<String, String>,
    pub mutation_ctr: u64,
    pub has_any_class_filter: bool,
    pub filter_handling: bool,
    pub has_renamed_my: bool,
    pub ns_to_owner: FxMapK<u32, u32>,
    pub my_detached: FxMapK<u32, ()>,
    pub myclass_detached: FxMapK<u32, ()>,
    pub caches: OoCaches,
    pub prop_cfg_busy: bool,
    /// OO object-command extension dispatch id (ExtCall service entry).
    pub obj_ext_id: u16,
    /// Coroutine snapshot tokens → saved ActiveMethod stacks (owned by
    /// module state; core only carries opaque token strings across freeze).
    pub coro_states: std::collections::HashMap<u64, Vec<ActiveMethod>>,
    pub coro_token: u64,
}

impl OoState {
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
        self.ns_counter.replace(self.ns_counter.get() + 1) + 1
    }

    pub(crate) fn obj_insert(&mut self, key: &str, v: OoObject) -> Option<OoObject> {
        let id = self.intern_name(key);
        self.objects.insert(id, v)
    }

    #[inline]
    pub(crate) fn ns_owner(&self, ns: &str) -> Option<&str> {
        self.lookup_name(ns).and_then(|id| {
            if self.objects.get(&id).is_some_and(|o| o.ns == id) {
                Some(self.name_of(id))
            } else {
                self.ns_to_owner.get(&id).map(|&v| self.name_of(v))
            }
        })
    }
    #[inline]
    fn resolve_virtual_owner(
        &self,
        qualified_cmd: &str,
        suffix: &str,
        detached: &FxMapK<u32, ()>,
    ) -> Option<&str> {
        qualified_cmd
            .strip_suffix(suffix)
            .filter(|ns| {
                !self
                    .lookup_name(ns)
                    .is_some_and(|id| detached.contains_key(&id))
            })
            .and_then(|ns| self.ns_owner(ns))
    }
    #[inline]
    pub(crate) fn cur_obj_id(&self) -> usize {
        self.ns_counter.get()
    }
    #[inline]
    pub(crate) fn obj_get(&self, key: &str) -> Option<&OoObject> {
        self.lookup_name(key).and_then(|id| self.objects.get(&id))
    }
    #[inline]
    pub(crate) fn obj_get_mut(&mut self, key: &str) -> Option<&mut OoObject> {
        self.lookup_name(key)
            .and_then(|id| self.objects.get_mut(&id))
    }
    #[inline]
    pub(crate) fn record_ns_insert(&mut self, ns: &str) {
        if let Some(t) = ns.strip_prefix("::oo::").filter(|t| !t.contains("::")) {
            self.oo_ns_table.insert_find(t, ());
        }
    }
    #[inline]
    pub(crate) fn record_ns_delete(&mut self, ns: &str) {
        if let Some(t) = ns.strip_prefix("::oo::").filter(|t| !t.contains("::")) {
            self.oo_ns_table.delete(t);
        }
    }
    #[inline]
    pub(crate) fn obj_contains(&self, key: &str) -> bool {
        self.lookup_name(key)
            .is_some_and(|id| self.objects.contains_key(&id))
    }
    #[inline]
    pub(crate) fn obj_remove(&mut self, key: &str) -> Option<OoObject> {
        self.lookup_name(key)
            .and_then(|id| self.objects.remove(&id))
    }
    #[inline]
    pub(crate) fn class_of(&self, key: &str) -> Option<&ClassPart> {
        self.obj_get(key).and_then(|o| o.as_class())
    }
    #[inline]
    pub(crate) fn class_of_mut(&mut self, key: &str) -> Option<&mut ClassPart> {
        self.obj_get_mut(key).and_then(|o| o.as_class_mut())
    }
    #[inline]
    pub(crate) fn is_class(&self, key: &str) -> bool {
        self.obj_get(key).is_some_and(|o| o.is_class())
    }
    #[inline]
    pub(crate) fn name_of(&self, id: u32) -> &str {
        self.interner.get(to_sym_id(id))
    }
    #[inline]
    pub(crate) fn lookup_name(&self, s: &str) -> Option<u32> {
        self.interner.lookup(s).map(perf_guard::SymId::as_u32)
    }
    #[inline]
    pub(crate) fn intern_name(&mut self, s: &str) -> u32 {
        self.interner.intern(s).as_u32()
    }
    #[inline]
    pub(crate) fn is_object_ns(&self, ns: &str) -> bool {
        self.ns_owner(ns).is_some()
    }
    #[inline]
    pub(crate) fn ns_has_delegate_child(&self, ns: &str) -> bool {
        self.ns_owner(ns)
            .and_then(|o| self.class_of(o))
            .is_some_and(|c| c.delegate.is_some())
    }
    #[inline]
    pub(crate) fn is_delegate_parent_ns(&self, ns: &str) -> bool {
        ns.strip_suffix(":: oo ")
            .is_some_and(|p| self.ns_has_delegate_child(p))
    }
    #[inline]
    pub(crate) fn has_virtual_my(&self, ns: &str) -> bool {
        self.is_object_ns(ns)
            && self
                .lookup_name(ns)
                .map_or(true, |id| !self.my_detached.contains_key(&id))
    }
    #[inline]
    pub(crate) fn resolve_virtual_my_owner(&self, qualified_cmd: &str) -> Option<&str> {
        self.resolve_virtual_owner(qualified_cmd, "::my", &self.my_detached)
    }
    #[inline]
    pub(crate) fn resolve_virtual_myclass_owner(&self, qualified_cmd: &str) -> Option<&str> {
        self.resolve_virtual_owner(qualified_cmd, "::myclass", &self.myclass_detached)
    }
}

#[inline]
pub(crate) fn cmd_oo_my_fn() -> rtcl_vm::command::CommandFunc {
    cmd_oo_my
}
#[inline]
pub(crate) fn cmd_oo_myclass_fn() -> rtcl_vm::command::CommandFunc {
    cmd_oo_myclass
}

fn materialize_virtual(
    interp: &mut Interp,
    old_name: &str,
    bare: &str,
    suffix: &str,
    myclass: bool,
) {
    let resolve = |interp: &Interp, cmd: &str| -> Option<String> {
        if myclass {
            oo!(interp)
                .resolve_virtual_myclass_owner(cmd)
                .map(str::to_string)
        } else {
            oo!(interp)
                .resolve_virtual_my_owner(cmd)
                .map(str::to_string)
        }
    };
    let cand = if old_name.starts_with("::") {
        normalise(old_name)
    } else if old_name.contains("::") {
        let q = qualify(
            &interp.syms.borrow().get(interp.current_namespace),
            old_name,
        );
        if resolve(interp, &q).is_some() {
            q
        } else {
            format!("::{old_name}")
        }
    } else if old_name == bare {
        qualify(&interp.syms.borrow().get(interp.current_namespace), bare)
    } else {
        return;
    };
    let (Some(owner), Some(ns)) = (resolve(interp, &cand), cand.strip_suffix(suffix)) else {
        return;
    };
    if interp.cmd.builtin_contains(&cand) || interp.cmd.proc_contains(&cand) {
        return;
    }
    let ns_id = oo_mut!(interp).intern_name(ns);
    if myclass {
        oo_mut!(interp).myclass_detached.insert(ns_id, ());
        interp.cmd.builtin_insert(cand.clone(), cmd_oo_myclass);
        oo_mut!(interp).myclass_commands.insert(cand, owner);
    } else {
        oo_mut!(interp).my_detached.insert(ns_id, ());
        interp.cmd.builtin_insert(cand.clone(), cmd_oo_my);
        oo_mut!(interp).my_commands.insert(cand, owner);
    }
    oo_mut!(interp).has_renamed_my = true;
}

// Materialise a virtual `::oo::ObjN::my` before `rename` resolves it.
#[inline]
pub(crate) fn materialize_virtual_my(interp: &mut Interp, old_name: &str) {
    materialize_virtual(interp, old_name, "my", "::my", false)
}
/// Materialise a virtual `::oo::ObjN::myclass` before `rename` resolves it.
#[inline]
pub(crate) fn materialize_virtual_myclass(interp: &mut Interp, old_name: &str) {
    materialize_virtual(interp, old_name, "myclass", "::myclass", true)
}
