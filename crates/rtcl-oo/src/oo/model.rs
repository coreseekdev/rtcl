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
pub(super) type ProcMemoMap = FxMapK<MethodDefId, ProcMemo>;

pub(super) type HeadCache = (Value, u32, Value, Value);

#[derive(Default)]
pub(crate) struct MethodCacheData {
    memos: ProcMemoMap,
    heads: FxMapK<MethodDefId, HeadCache>,
}

impl MethodCacheData {
    pub(crate) fn clear(&mut self) {
        self.memos.clear();
        self.heads.clear();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct MethodDefId(u64);

impl MethodDefId {
    #[inline]
    fn from_raw(raw: u64) -> Self {
        Self(raw)
    }
}

/// A method definition (own methods, forwards, constructors, destructors).
#[derive(Clone)]
pub(crate) struct MethodDef {
    pub id: MethodDefId,
    pub params: Rc<[(String, Option<String>)]>,
    pub body: u32,
    pub exported: bool,
    pub private: bool,
    pub kind: MethodKind,
    pub src: Option<(std::rc::Rc<str>, usize)>,
}

impl std::fmt::Debug for MethodDef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MethodDef")
            .field("body", &self.body)
            .field("kind", &self.kind)
            .field("exported", &self.exported)
            .field("private", &self.private)
            .finish()
    }
}

impl MethodDef {
    #[inline]
    pub(super) fn new(
        interp: &Interp,
        params: Rc<[(String, Option<String>)]>,
        body: u32,
        exported: bool,
        private: bool,
        kind: MethodKind,
        src: Option<(Rc<str>, usize)>,
    ) -> Self {
        Self {
            id: oo_alloc_method_id(interp),
            params,
            body,
            exported,
            private,
            kind,
            src,
        }
    }
    #[inline]
    pub(super) fn unexported(interp: &Interp, kind: MethodKind) -> Self {
        Self::new(
            interp,
            Vec::new().into(),
            oo_empty_id(interp),
            false,
            false,
            kind,
            None,
        )
    }
    #[inline]
    pub(super) fn builtin(interp: &Interp, name: &'static str, exported: bool) -> Self {
        Self::new(
            interp,
            Vec::new().into(),
            oo_empty_id(interp),
            exported,
            false,
            MethodKind::Builtin(name),
            None,
        )
    }
    #[inline]
    pub(super) fn tcl(
        interp: &Interp,
        params: Vec<(String, Option<String>)>,
        body: u32,
        exported: bool,
        private: bool,
    ) -> Self {
        Self::new(
            interp,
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
            interp,
            Vec::new().into(),
            oo_empty_id(interp),
            exported,
            private,
            MethodKind::Forward { cmd, prefix },
            None,
        )
    }
    #[inline]
    pub(super) fn slot(interp: &Interp, n: &'static str, exported: bool) -> Self {
        Self::new(
            interp,
            Vec::new().into(),
            oo_empty_id(interp),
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

pub(crate) fn method_exit_tag_for(interp: &Interp, a: &ActiveMethod) -> Option<String> {
    let method = oo_name_of(interp, a.method);
    match a.chain.get(a.index)?.owner {
        Owner::Class(cid) => {
            let c = oo_name_of(interp, cid);
            Some(match method {
                "destructor" => format!("class \"{c}\" destructor"),
                "constructor" => format!("class \"{c}\" constructor"),
                m => format!("class \"{c}\" method \"{m}\""),
            })
        }
        Owner::Object => Some(format!(
            "object \"{}\" method \"{method}\"",
            oo_name_of(interp, a.obj)
        )),
    }
}

#[inline]
pub(crate) fn frame_keys_for(
    interp: &Interp,
    a: &ActiveMethod,
) -> Option<(String, &'static str, String)> {
    match a.chain.get(a.index)?.owner {
        Owner::Class(cid) => Some((
            oo_name_of(interp, a.method).to_string(),
            "class",
            oo_name_of(interp, cid).to_string(),
        )),
        Owner::Object => Some((
            oo_name_of(interp, a.method).to_string(),
            "object",
            oo_name_of(interp, a.obj).to_string(),
        )),
    }
}
/// 摘出 `frames_base` 之上的全部活跃方法语境（挂起边界）。返回底→顶序 的条目，frame_depth 已平移到记录坐标（0 = 记录帧链底）。
pub(crate) fn oo_ctx_suspend(interp: &mut Interp, frames_base: usize) -> Vec<ActiveMethod> {
    let idx = active_stack(interp)
        .iter()
        .rposition(|a| a.frame_depth < frames_base)
        .map_or(0, |i| i + 1);
    let mut moved = active_stack_mut(interp)
        .map(|active| active.split_off(idx))
        .unwrap_or_default();
    for a in &mut moved {
        a.frame_depth -= frames_base;
    }
    moved.reverse();
    moved
}

/// 回放冻结的方法语境（恢复边界）：frame_depth 平移回栈坐标后按原栈序 压回。与 [`Self::oo_ctx_suspend`] 严格成对（终态路径的条目由 coro.rs 以同函数摘出后丢弃）。
pub(crate) fn oo_ctx_resume(interp: &mut Interp, frames_base: usize, entries: Vec<ActiveMethod>) {
    if let Some(active) = active_stack_mut(interp) {
        active.extend(entries.into_iter().map(|mut a| {
            a.frame_depth += frames_base;
            a
        }));
    }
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
    let owned = oo_name_of(interp, id).to_string();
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

pub(crate) struct OoCaches {
    pub chains: FxMapK<ChainCacheKey, (u64, Rc<[ChainEntry]>)>,
    pub obj_chain_count: usize,
    pub empty_chain: Rc<[ChainEntry]>,
    pub obj_slot: Option<OoCallCache>,
    pub my_slots: [Option<OoCallCache>; 2],
    pub my_slot_next: u8,
    pub keys: FxMapK<(u32, u32), (u64, u32)>,
    pub has_oo_ns_key: bool,
}

impl std::fmt::Debug for OoCaches {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OoCaches")
            .field("chains", &self.chains.len())
            .field("obj_chain_count", &self.obj_chain_count)
            .finish()
    }
}

impl Default for OoCaches {
    fn default() -> Self {
        Self {
            chains: FxMapK::default(),
            obj_chain_count: 0,
            empty_chain: Rc::default(),
            obj_slot: None,
            my_slots: [None, None],
            my_slot_next: 0,
            keys: FxMapK::default(),
            has_oo_ns_key: false,
        }
    }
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
        self.keys.clear();
        self.has_oo_ns_key = false;
    }

    pub(crate) fn clear_all(&mut self) {
        self.on_detach(None, true);
    }

    #[inline]
    pub(crate) fn evict_oo_ns_keys(&mut self, oo_ns_id: u32) {
        if self.has_oo_ns_key {
            self.keys.retain(|(ns, _), _| *ns != oo_ns_id);
            self.has_oo_ns_key = false;
        }
    }
}

/// Published page handles for the loaded OO module (one opaque root page).
#[derive(Debug, Clone, Copy)]
pub(crate) struct OoPages {
    pub interner_page: rtcl_vm::interp::page_table::PageId,
    pub objects_page: rtcl_vm::interp::page_table::PageId,
    pub active_page: rtcl_vm::interp::page_table::PageId,
    pub proc_memo_page: rtcl_vm::interp::page_table::PageId,
    pub caches_page: rtcl_vm::interp::page_table::PageId,
    pub method_ids_page: rtcl_vm::interp::page_table::PageId,
}

pub(crate) fn oo_pages(interp: &Interp) -> OoPages {
    let root = interp
        .module_root_page("oo")
        .expect("TclOO runtime module is not loaded");
    *interp
        .pages
        .typed_by_id::<OoPages>(root)
        .expect("OO root page is allocated")
}

pub(crate) fn oo_alloc_method_id(interp: &Interp) -> MethodDefId {
    let page_no = oo_pages(interp).method_ids_page;
    let next = interp
        .pages
        .typed_by_id::<std::cell::Cell<u64>>(page_no)
        .expect("OO method id page is allocated");
    let id = next.get();
    next.set(id.checked_add(1).expect("OO method id space exhausted"));
    MethodDefId::from_raw(id)
}

pub(crate) fn oo_caches(interp: &Interp) -> &OoCaches {
    let page_no = oo_pages(interp).caches_page;
    interp
        .pages
        .typed_by_id::<OoCaches>(page_no)
        .expect("OO cache page is allocated")
}

pub(crate) fn oo_caches_mut(interp: &mut Interp) -> &mut OoCaches {
    let page_no = oo_pages(interp).caches_page;
    interp
        .pages
        .typed_mut_by_id::<OoCaches>(page_no)
        .expect("OO cache page is allocated")
}

const OO_STRING_PAGE_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, Copy)]
struct OoStrSpan {
    page: rtcl_vm::interp::page_table::PageId,
    off: u32,
    len: u32,
    hash: u64,
}

#[derive(Default)]
pub(crate) struct OoInterner {
    spans: Vec<OoStrSpan>,
    buckets: Vec<u32>,
    pub(crate) string_pages: Vec<rtcl_vm::interp::page_table::PageId>,
    active_page: Option<rtcl_vm::interp::page_table::PageId>,
}

impl OoInterner {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn rehash(&mut self, new_cap: usize) {
        debug_assert!(new_cap.is_power_of_two());
        let mut new_buckets = vec![0u32; new_cap];
        let mask = new_cap - 1;
        for (idx, span) in self.spans.iter().enumerate() {
            let mut slot = (span.hash as usize) & mask;
            while new_buckets[slot] != 0 {
                slot = (slot + 1) & mask;
            }
            new_buckets[slot] = (idx as u32) + 1;
        }
        self.buckets = new_buckets;
    }

    fn insert_bucket(&mut self, hash: u64, id: u32) {
        if self.buckets.is_empty() || (self.spans.len() + 1) * 10 >= self.buckets.len() * 7 {
            let new_cap = if self.buckets.is_empty() {
                32
            } else {
                self.buckets.len() * 2
            };
            self.rehash(new_cap);
        }
        let mask = self.buckets.len() - 1;
        let mut slot = (hash as usize) & mask;
        while self.buckets[slot] != 0 {
            slot = (slot + 1) & mask;
        }
        self.buckets[slot] = id;
    }

    fn lookup(&self, pages: &rtcl_vm::interp::page_table::PageTable, name: &str) -> Option<u32> {
        if self.buckets.is_empty() {
            return None;
        }
        let hash = oo_hash_bytes(name.as_bytes());
        let mask = self.buckets.len() - 1;
        let mut slot = (hash as usize) & mask;
        loop {
            let entry = self.buckets[slot];
            if entry == 0 {
                return None;
            }
            let idx = (entry - 1) as usize;
            let span = *self.spans.get(idx)?;
            if span.hash == hash {
                let bytes = pages.page_bytes_by_id(span.page)?;
                let start = span.off as usize;
                let end = start + span.len as usize;
                if bytes.get(start..end) == Some(name.as_bytes()) {
                    return Some(entry);
                }
            }
            slot = (slot + 1) & mask;
        }
    }

    fn name<'a>(
        &self,
        pages: &'a rtcl_vm::interp::page_table::PageTable,
        id: u32,
    ) -> Option<&'a str> {
        let span = *self.spans.get(to_sym_id(id).index())?;
        let bytes = pages.page_bytes_by_id(span.page)?;
        let start = span.off as usize;
        let end = start + span.len as usize;
        std::str::from_utf8(bytes.get(start..end)?).ok()
    }
}

fn oo_hash_bytes(mut bytes: &[u8]) -> u64 {
    const K: u64 = 0x517c_c1b7_2722_0a95;
    let mut hash: u64 = 0;
    while bytes.len() >= 8 {
        let word = u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]);
        hash = (hash.rotate_left(5) ^ word).wrapping_mul(K);
        bytes = &bytes[8..];
    }
    if bytes.len() >= 4 {
        let word = u64::from(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]));
        hash = (hash.rotate_left(5) ^ word).wrapping_mul(K);
        bytes = &bytes[4..];
    }
    for &b in bytes {
        hash = (hash.rotate_left(5) ^ u64::from(b)).wrapping_mul(K);
    }
    hash
}

pub(crate) fn oo_name_of<'a>(interp: &'a Interp, id: u32) -> &'a str {
    let page = oo_pages(interp).interner_page;
    let interner = interp
        .pages
        .typed_by_id::<OoInterner>(page)
        .expect("OO interner page is allocated");
    interner
        .name(&interp.pages, id)
        .expect("OO name id is interned")
}

pub(crate) fn oo_lookup_name(interp: &Interp, name: &str) -> Option<u32> {
    let page = oo_pages(interp).interner_page;
    let interner = interp.pages.typed_by_id::<OoInterner>(page)?;
    interner.lookup(&interp.pages, name)
}

pub(crate) fn oo_intern_name(interp: &mut Interp, name: &str) -> u32 {
    if let Some(id) = oo_lookup_name(interp, name) {
        return id;
    }
    let root = oo_pages(interp);
    let hash = oo_hash_bytes(name.as_bytes());
    let active = interp
        .pages
        .typed_by_id::<OoInterner>(root.interner_page)
        .and_then(|interner| interner.active_page);
    let fits = active.is_some_and(|page| {
        interp
            .pages
            .page_bytes_by_id(page)
            .is_some_and(|bytes| bytes.len().saturating_add(name.len()) <= OO_STRING_PAGE_BYTES)
    });
    let new_page = if fits {
        None
    } else {
        Some(interp.pages.alloc_typed_page_id(
            rtcl_vm::interp::page_table::PageKind::String,
            Vec::<u8>::new(),
        ))
    };
    let page = new_page.or(active).expect("OO string page is active");
    let (off, len) = interp
        .pages
        .append_bytes_by_id(page, name.as_bytes())
        .expect("OO string page append");
    let interner = interp
        .pages
        .typed_mut_by_id::<OoInterner>(root.interner_page)
        .expect("OO interner page is allocated");
    if let Some(page) = new_page {
        interner.string_pages.push(page);
        interner.active_page = Some(page);
    }
    let idx = interner.spans.len();
    interner.spans.push(OoStrSpan {
        page,
        off,
        len,
        hash,
    });
    interner.insert_bucket(hash, (idx as u32) + 1);
    (idx as u32) + 1
}

pub(crate) type OoObjectMap = FxMapK<u32, OoObject>;

pub(crate) fn oo_object_map(interp: &Interp) -> Option<&OoObjectMap> {
    let page_no = oo_pages(interp).objects_page;
    interp.pages.typed_by_id::<OoObjectMap>(page_no)
}

pub(crate) fn oo_object_map_mut(interp: &mut Interp) -> Option<&mut OoObjectMap> {
    let page_no = oo_pages(interp).objects_page;
    interp.pages.typed_mut_by_id::<OoObjectMap>(page_no)
}

pub(crate) fn oo_obj_insert(interp: &mut Interp, key: &str, value: OoObject) -> Option<OoObject> {
    let page_no = oo_pages(interp).objects_page;
    let id = oo_intern_name(interp, key);
    interp
        .pages
        .typed_mut_by_id::<OoObjectMap>(page_no)?
        .insert(id, value)
}

pub(crate) fn oo_obj_insert_by_id(
    interp: &mut Interp,
    id: u32,
    value: OoObject,
) -> Option<OoObject> {
    let page_no = oo_pages(interp).objects_page;
    interp
        .pages
        .typed_mut_by_id::<OoObjectMap>(page_no)?
        .insert(id, value)
}

pub(crate) fn oo_obj_contains_id(interp: &Interp, id: u32) -> bool {
    let page_no = oo_pages(interp).objects_page;
    interp
        .pages
        .typed_by_id::<OoObjectMap>(page_no)
        .is_some_and(|map| map.contains_key(&id))
}

pub(crate) fn oo_obj_get<'a>(interp: &'a Interp, key: &str) -> Option<&'a OoObject> {
    let page_no = oo_pages(interp).objects_page;
    let id = oo_lookup_name(interp, key)?;
    interp.pages.typed_by_id::<OoObjectMap>(page_no)?.get(&id)
}

pub(crate) fn oo_obj_get_by_id(interp: &Interp, id: u32) -> Option<&OoObject> {
    let page_no = oo_pages(interp).objects_page;
    interp.pages.typed_by_id::<OoObjectMap>(page_no)?.get(&id)
}

pub(crate) fn oo_obj_get_mut<'a>(interp: &'a mut Interp, key: &str) -> Option<&'a mut OoObject> {
    let page_no = oo_pages(interp).objects_page;
    let id = oo_lookup_name(interp, key)?;
    interp
        .pages
        .typed_mut_by_id::<OoObjectMap>(page_no)?
        .get_mut(&id)
}

pub(crate) fn oo_obj_get_mut_by_id(interp: &mut Interp, id: u32) -> Option<&mut OoObject> {
    let page_no = oo_pages(interp).objects_page;
    interp
        .pages
        .typed_mut_by_id::<OoObjectMap>(page_no)?
        .get_mut(&id)
}

pub(crate) fn oo_obj_contains(interp: &Interp, key: &str) -> bool {
    let page_no = oo_pages(interp).objects_page;
    let Some(id) = oo_lookup_name(interp, key) else {
        return false;
    };
    interp
        .pages
        .typed_by_id::<OoObjectMap>(page_no)
        .is_some_and(|map| map.contains_key(&id))
}

pub(crate) fn oo_obj_remove(interp: &mut Interp, key: &str) -> Option<OoObject> {
    let page_no = oo_pages(interp).objects_page;
    let id = oo_lookup_name(interp, key)?;
    interp
        .pages
        .typed_mut_by_id::<OoObjectMap>(page_no)?
        .remove(&id)
}

pub(crate) fn oo_class_of<'a>(interp: &'a Interp, key: &str) -> Option<&'a ClassPart> {
    oo_obj_get(interp, key).and_then(|o| o.as_class())
}

pub(crate) fn oo_class_of_mut<'a>(interp: &'a mut Interp, key: &str) -> Option<&'a mut ClassPart> {
    oo_obj_get_mut(interp, key).and_then(|o| o.as_class_mut())
}

pub(crate) fn oo_is_class(interp: &Interp, key: &str) -> bool {
    oo_obj_get(interp, key).is_some_and(|o| o.is_class())
}

pub(crate) fn active_stack(interp: &Interp) -> &[ActiveMethod] {
    let page_no = oo_pages(interp).active_page;
    interp
        .pages
        .typed_by_id::<Vec<ActiveMethod>>(page_no)
        .map_or(&[], Vec::as_slice)
}

pub(crate) fn active_stack_mut(interp: &mut Interp) -> Option<&mut Vec<ActiveMethod>> {
    let page_no = oo_pages(interp).active_page;
    interp.pages.typed_mut_by_id::<Vec<ActiveMethod>>(page_no)
}

pub(crate) fn take_proc_memo(interp: &mut Interp, id: MethodDefId) -> ProcMemo {
    let page_no = oo_pages(interp).proc_memo_page;
    interp
        .pages
        .typed_mut_by_id::<MethodCacheData>(page_no)
        .and_then(|cache| cache.memos.remove(&id))
        .unwrap_or_default()
}

pub(crate) fn store_proc_memo(interp: &mut Interp, id: MethodDefId, memo: ProcMemo) {
    let page_no = oo_pages(interp).proc_memo_page;
    if let Some(cache) = interp.pages.typed_mut_by_id::<MethodCacheData>(page_no) {
        if memo.is_empty() {
            cache.memos.remove(&id);
        } else {
            cache.memos.insert(id, memo);
        }
    }
}

pub(crate) fn take_head_cache(interp: &mut Interp, id: MethodDefId) -> Option<HeadCache> {
    let page_no = oo_pages(interp).proc_memo_page;
    interp
        .pages
        .typed_mut_by_id::<MethodCacheData>(page_no)
        .and_then(|cache| cache.heads.remove(&id))
}

pub(crate) fn store_head_cache(interp: &mut Interp, id: MethodDefId, head: Option<HeadCache>) {
    let page_no = oo_pages(interp).proc_memo_page;
    if let Some(cache) = interp.pages.typed_mut_by_id::<MethodCacheData>(page_no) {
        match head {
            Some(head) => {
                cache.heads.insert(id, head);
            }
            None => {
                cache.heads.remove(&id);
            }
        }
    }
}

pub(crate) fn drop_proc_memo(interp: &mut Interp, id: MethodDefId) {
    let page_no = oo_pages(interp).proc_memo_page;
    if let Some(cache) = interp.pages.typed_mut_by_id::<MethodCacheData>(page_no) {
        cache.memos.remove(&id);
        cache.heads.remove(&id);
    }
}

pub(crate) fn inspect_proc_memo<R>(
    interp: &Interp,
    id: MethodDefId,
    f: impl FnOnce(&ProcMemo) -> R,
) -> Option<R> {
    let page_no = oo_pages(interp).proc_memo_page;
    interp
        .pages
        .typed_by_id::<MethodCacheData>(page_no)
        .and_then(|cache| cache.memos.get(&id))
        .map(f)
}

pub(crate) fn drop_object_proc_memos(interp: &mut Interp, object: &OoObject) {
    let page_no = oo_pages(interp).proc_memo_page;
    let Some(cache) = interp.pages.typed_mut_by_id::<MethodCacheData>(page_no) else {
        return;
    };
    if let Some(extra) = &object.extra {
        for (_, def) in &extra.methods {
            cache.memos.remove(&def.id);
            cache.heads.remove(&def.id);
        }
    }
    if let Some(part) = &object.class_part {
        for (_, def) in &part.methods {
            cache.memos.remove(&def.id);
            cache.heads.remove(&def.id);
        }
        if let Some(def) = &part.constructor {
            cache.memos.remove(&def.id);
            cache.heads.remove(&def.id);
        }
        if let Some(def) = &part.destructor {
            cache.memos.remove(&def.id);
            cache.heads.remove(&def.id);
        }
    }
}

pub(crate) fn oo_cur_obj_id(interp: &Interp) -> usize {
    interp
        .shared_data::<std::cell::Cell<usize>>("oo.ns_counter")
        .map_or(0, |counter| counter.get())
}

pub(crate) fn oo_alloc_obj_id(interp: &Interp) -> usize {
    let Some(counter) = interp.shared_data::<std::cell::Cell<usize>>("oo.ns_counter") else {
        return 0;
    };
    counter.replace(counter.get() + 1) + 1
}

// ── suspended coroutine context codec (control-register data) ──────────

struct StateWriter {
    buf: Vec<u8>,
}

impl StateWriter {
    fn new() -> Self {
        Self { buf: Vec::new() }
    }

    fn u8(&mut self, value: u8) {
        self.buf.push(value);
    }

    fn u32(&mut self, value: u32) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    fn u64(&mut self, value: u64) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    fn bool(&mut self, value: bool) {
        self.u8(u8::from(value));
    }

    fn str(&mut self, value: &str) {
        self.u32(value.len() as u32);
        self.buf.extend_from_slice(value.as_bytes());
    }

    fn opt_str(&mut self, value: Option<&str>) {
        match value {
            Some(s) => {
                self.u8(1);
                self.str(s);
            }
            None => self.u8(0),
        }
    }

    fn strs(&mut self, values: &[String]) {
        self.u32(values.len() as u32);
        for value in values {
            self.str(value);
        }
    }

    fn owner(&mut self, interp: &Interp, owner: Owner) {
        match owner {
            Owner::Object => self.u8(0),
            Owner::Class(cid) => {
                self.u8(1);
                self.str(&oo_name_of(interp, cid));
            }
        }
    }

    fn opt_owner(&mut self, interp: &Interp, owner: Option<Owner>) {
        match owner {
            Some(owner) => {
                self.u8(1);
                self.owner(interp, owner);
            }
            None => self.u8(0),
        }
    }

    fn method_kind(&mut self, kind: &MethodKind) {
        match kind {
            MethodKind::Tcl => self.u8(0),
            MethodKind::Forward { cmd, prefix } => {
                self.u8(1);
                self.str(cmd);
                self.strs(prefix);
            }
            MethodKind::Builtin(name) => {
                self.u8(2);
                self.str(name);
            }
            MethodKind::Slot(name) => {
                self.u8(3);
                self.str(name);
            }
            MethodKind::SlotAccessor { slot, word, which } => {
                self.u8(4);
                self.u32(*slot);
                self.str(word);
                self.u8(*which);
            }
            MethodKind::PropAccessor { var, is_getter } => {
                self.u8(5);
                self.str(var);
                self.bool(*is_getter);
            }
        }
    }

    fn method_def(&mut self, interp: &Interp, def: &MethodDef) {
        self.u32(def.params.len() as u32);
        for (name, default) in def.params.iter() {
            self.str(name);
            self.opt_str(default.as_deref());
        }
        self.str(&oo_name_of(interp, def.body));
        self.bool(def.exported);
        self.bool(def.private);
        self.method_kind(&def.kind);
        match &def.src {
            Some((src, line)) => {
                self.u8(1);
                self.str(src);
                self.u64(*line as u64);
            }
            None => self.u8(0),
        }
    }

    fn chain_entry(&mut self, interp: &Interp, entry: &ChainEntry) {
        self.owner(interp, entry.owner);
        self.str(&entry.name);
        self.method_def(interp, &entry.def);
        match &entry.vars {
            Some(vars) => {
                self.u8(1);
                self.strs(vars);
            }
            None => self.u8(0),
        }
        self.bool(entry.internal);
        match &entry.private_vars {
            Some(vars) => {
                self.u8(1);
                self.u32(vars.len() as u32);
                for (name, epoch) in vars.iter() {
                    self.str(name);
                    self.u64(*epoch as u64);
                }
            }
            None => self.u8(0),
        }
        self.bool(entry.is_filter);
        match entry.filter_declarer {
            Some(id) => {
                self.u8(1);
                self.str(&oo_name_of(interp, id));
            }
            None => self.u8(0),
        }
    }

    fn active(&mut self, interp: &Interp, active: &ActiveMethod) {
        self.str(&oo_name_of(interp, active.obj));
        self.str(&oo_name_of(interp, active.method));
        self.u32(active.chain.len() as u32);
        for entry in active.chain.iter() {
            self.chain_entry(interp, entry);
        }
        self.u64(active.index as u64);
        self.u64(active.frame_depth as u64);
        self.bool(active.virtual_frame);
        self.bool(active.chain_invalid);
        self.bool(active.private_view);
        self.opt_owner(interp, active.ctx);
        self.bool(active.unknown_chain);
    }
}

struct StateReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> StateReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(len)?;
        let out = self.buf.get(self.pos..end)?;
        self.pos = end;
        Some(out)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn u32(&mut self) -> Option<u32> {
        let bytes = self.take(4)?;
        Some(u32::from_le_bytes(bytes.try_into().ok()?))
    }

    fn u64(&mut self) -> Option<u64> {
        let bytes = self.take(8)?;
        Some(u64::from_le_bytes(bytes.try_into().ok()?))
    }

    fn bool(&mut self) -> Option<bool> {
        match self.u8()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    fn str(&mut self) -> Option<String> {
        let len = self.u32()? as usize;
        let bytes = self.take(len)?;
        core::str::from_utf8(bytes).ok().map(str::to_string)
    }

    fn opt_str(&mut self) -> Option<Option<String>> {
        match self.u8()? {
            0 => Some(None),
            1 => Some(Some(self.str()?)),
            _ => None,
        }
    }

    fn strs(&mut self) -> Option<Vec<String>> {
        let len = self.u32()? as usize;
        let mut out = Vec::new();
        for _ in 0..len {
            out.push(self.str()?);
        }
        Some(out)
    }

    fn intern(interp: &mut Interp, s: &str) -> u32 {
        oo_intern_name(interp, s)
    }

    fn owner(&mut self, interp: &mut Interp) -> Option<Owner> {
        match self.u8()? {
            0 => Some(Owner::Object),
            1 => Some(Owner::Class(Self::intern(interp, &self.str()?))),
            _ => None,
        }
    }

    fn opt_owner(&mut self, interp: &mut Interp) -> Option<Option<Owner>> {
        match self.u8()? {
            0 => Some(None),
            1 => Some(Some(self.owner(interp)?)),
            _ => None,
        }
    }

    fn static_name(raw: &str, builtin: bool) -> Option<&'static str> {
        let names: &[&'static str] = if builtin {
            &[
                "<cloned>",
                "class_ctor",
                "configure",
                "create",
                "createWithNamespace",
                "destroy",
                "eval",
                "new",
                "singleton_cloned",
                "singleton_destroy",
                "unknown",
                "variable",
                "varname",
            ]
        } else {
            &[
                "-append",
                "-appendifnew",
                "-clear",
                "-prepend",
                "-remove",
                "-set",
                "Get",
                "Resolve",
                "Set",
                "filter",
                "mixin",
                "objreadableproperties",
                "objwritableproperties",
                "readableproperties",
                "superclass",
                "unknown",
                "variable",
                "writableproperties",
            ]
        };
        names.iter().copied().find(|name| *name == raw)
    }

    fn method_kind(&mut self) -> Option<MethodKind> {
        match self.u8()? {
            0 => Some(MethodKind::Tcl),
            1 => Some(MethodKind::Forward {
                cmd: self.str()?,
                prefix: self.strs()?,
            }),
            2 => Some(MethodKind::Builtin(Self::static_name(&self.str()?, true)?)),
            3 => Some(MethodKind::Slot(Self::static_name(&self.str()?, false)?)),
            4 => Some(MethodKind::SlotAccessor {
                slot: self.u32()?,
                word: Self::static_name(&self.str()?, false)?,
                which: self.u8()?,
            }),
            5 => Some(MethodKind::PropAccessor {
                var: self.str()?,
                is_getter: self.bool()?,
            }),
            _ => None,
        }
    }

    fn method_def(&mut self, interp: &mut Interp) -> Option<MethodDef> {
        let param_count = self.u32()? as usize;
        let mut params = Vec::new();
        for _ in 0..param_count {
            let name = self.str()?;
            let default = self.opt_str()?;
            params.push((name, default));
        }
        let body = Self::intern(interp, &self.str()?);
        let exported = self.bool()?;
        let private = self.bool()?;
        let kind = self.method_kind()?;
        let src = match self.u8()? {
            0 => None,
            1 => Some((Rc::from(self.str()?), self.u64()? as usize)),
            _ => return None,
        };
        Some(MethodDef::new(
            interp,
            params.into(),
            body,
            exported,
            private,
            kind,
            src,
        ))
    }

    fn chain_entry(&mut self, interp: &mut Interp) -> Option<ChainEntry> {
        let owner = self.owner(interp)?;
        let name = self.str()?;
        let def = self.method_def(interp)?;
        let vars = match self.u8()? {
            0 => None,
            1 => Some(Rc::from(self.strs()?)),
            _ => return None,
        };
        let internal = self.bool()?;
        let private_vars = match self.u8()? {
            0 => None,
            1 => {
                let count = self.u32()? as usize;
                let mut vars = Vec::new();
                for _ in 0..count {
                    vars.push((self.str()?, self.u64()? as usize));
                }
                Some(Rc::from(vars))
            }
            _ => return None,
        };
        let is_filter = self.bool()?;
        let filter_declarer = match self.u8()? {
            0 => None,
            1 => Some(Self::intern(interp, &self.str()?)),
            _ => return None,
        };
        Some(ChainEntry {
            owner,
            name,
            def,
            vars,
            internal,
            private_vars,
            is_filter,
            filter_declarer,
        })
    }

    fn active(&mut self, interp: &mut Interp) -> Option<ActiveMethod> {
        let obj = Self::intern(interp, &self.str()?);
        let method = Self::intern(interp, &self.str()?);
        let chain_len = self.u32()? as usize;
        let mut chain = Vec::new();
        for _ in 0..chain_len {
            chain.push(self.chain_entry(interp)?);
        }
        Some(ActiveMethod {
            obj,
            method,
            chain: Rc::from(chain),
            index: self.u64()? as usize,
            frame_depth: self.u64()? as usize,
            virtual_frame: self.bool()?,
            chain_invalid: self.bool()?,
            private_view: self.bool()?,
            ctx: self.opt_owner(interp)?,
            unknown_chain: self.bool()?,
        })
    }
}

const CORO_STATE_PREFIX: &str = "OO1:";

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn hex_decode(raw: &str) -> Option<Vec<u8>> {
    if raw.len() % 2 != 0 {
        return None;
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

pub(super) fn encode_coro_state(interp: &Interp, state: &[ActiveMethod]) -> String {
    let mut writer = StateWriter::new();
    writer.u32(state.len() as u32);
    for active in state {
        writer.active(interp, active);
    }
    format!("{CORO_STATE_PREFIX}{}", hex_encode(&writer.buf))
}

pub(super) fn decode_coro_state(interp: &mut Interp, token: &str) -> Option<Vec<ActiveMethod>> {
    let body = token.strip_prefix(CORO_STATE_PREFIX)?;
    let bytes = hex_decode(body)?;
    let mut reader = StateReader::new(&bytes);
    let count = reader.u32()? as usize;
    let mut state = Vec::new();
    for _ in 0..count {
        state.push(reader.active(interp)?);
    }
    (reader.pos == bytes.len()).then_some(state)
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
            resolve_virtual_myclass_owner(interp, cmd)
        } else {
            resolve_virtual_my_owner(interp, cmd)
        }
    };
    let cand = if old_name.starts_with("::") {
        normalise(old_name)
    } else if old_name.contains("::") {
        let q = qualify(interp.current_ns_name_str(), old_name);
        if resolve(interp, &q).is_some() {
            q
        } else {
            format!("::{old_name}")
        }
    } else if old_name == bare {
        qualify(interp.current_ns_name_str(), bare)
    } else {
        return;
    };
    let (Some(owner), Some(ns)) = (resolve(interp, &cand), cand.strip_suffix(suffix)) else {
        return;
    };
    if interp.cmd.builtin_contains(&cand) || interp.cmd.proc_contains(&cand) {
        return;
    }
    set_detached(interp, ns, myclass);
    if myclass {
        interp.cmd.builtin_insert(cand.clone(), cmd_oo_myclass);
        linked_insert(interp, TBL_MYCLASS_COMMANDS, &cand, &owner);
    } else {
        interp.cmd.builtin_insert(cand.clone(), cmd_oo_my);
        linked_insert(interp, TBL_MY_COMMANDS, &cand, &owner);
    }
    scalar_flag_set(interp, "has_renamed_my", true);
    sync_namespace_predicates(interp, ns);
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
