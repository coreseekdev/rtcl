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
use crate::interp::commands::namespace::{normalise, qualify};
use crate::interp::{Interp, InvalidationReason, ProcDef, Rc};
use crate::value::Value;
use core::cell::RefCell;

use crate::interp::varmap::FxHashedMap as HashMap;
type FxMapK<K, V> = crate::interp::varmap::FxHashedMap<K, V>;

use crate::interp::varmap::FxHashedSet as HashSet;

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
            crate::interp::commands::list::set_error_code(
                $interp,
                &ec::lookup_object(&crate::value::tcl_quote(typed)),
            );
            Error::Msg(format!("{} does not refer to an object", typed))
        } else {
            crate::interp::commands::list::set_error_code(
                $interp,
                &ec::lookup_class(&crate::value::tcl_quote(typed)),
            );
            Error::Msg(format!("{} does not refer to a class", typed))
        }
    }};
}

mod defwords;
mod dispatch;
mod info;
mod lifecycle;
mod model;
mod resolve;

pub(crate) use dispatch::cleanup_linked_cmds;
pub(crate) use info::cmd_info_entry;
pub(crate) use lifecycle::{cmd_namespace_entry, oo_rename};
pub(crate) use model::{
    cmd_oo_my_fn, cmd_oo_myclass_fn, materialize_virtual_my, materialize_virtual_myclass,
    oo_ctx_resume, oo_ctx_suspend, oo_frame_keys, oo_frame_keys_at, oo_method_exit_tag,
    ActiveMethod, OoState,
};
pub(crate) use resolve::method_context_live;

use defwords::*;
use dispatch::*;
use info::*;
use lifecycle::*;
use model::*;
use resolve::*;

// ── init ───────────────────────────────────────────────────────────────

fn builtin_method(interp: &Interp, name: &'static str) -> MethodDef {
    MethodDef {
        private: false,
        params: Vec::new().into(),
        body: interp.oo.empty_id,
        exported: true,
        kind: MethodKind::Builtin(name),
        proc_memo: fresh_memo(),
        head_cache: RefCell::new(None),
        src: None,
    }
}

/// The object dispatcher's canonical keys: object commands live in
/// `oo.objects`/`oo.classes` — one O(1) probe answers for every
/// instance without per-instance metadata bookkeeping.
pub(crate) fn is_object_command_key(interp: &Interp, key: &str) -> bool {
    interp.oo.obj_contains(key)
}

/// tcl::unsupported::disassemble/getbytecode 的 OO 校验/取体助手
/// （compile-18.13-18.58）：对象/类解析沿用 info object/class 同源。
pub(crate) fn bytecode_lookup_object(interp: &Interp, typed: &str) -> Option<String> {
    resolve::resolve_object_key(interp, typed).map(|s| s.to_string())
}

pub(crate) fn bytecode_lookup_class(interp: &mut Interp, typed: &str) -> Result<String> {
    info::resolve_class_arg(interp, typed)
}

pub(crate) fn bytecode_class_method_body(interp: &Interp, key: &str, meth: &str) -> Option<String> {
    info::class_method_def(interp, key, meth).map(|d| interp.oo.name_of(d.body).to_string())
}

pub(crate) fn bytecode_obj_method_body(interp: &Interp, key: &str, meth: &str) -> Option<String> {
    if let Some(o) = interp.oo.obj_get(key) {
        if let Some((_, d)) = o.methods().iter().find(|(n, _)| n == meth) {
            return Some(interp.oo.name_of(d.body).to_string());
        }
    }
    info::class_method_def(interp, key, meth).map(|d| interp.oo.name_of(d.body).to_string())
}

pub(crate) fn bytecode_ctor_dtor_body(interp: &Interp, key: &str, ctor: bool) -> Option<String> {
    let cp = interp.oo.class_of(key)?;
    let m = if ctor {
        cp.constructor.as_ref()
    } else {
        cp.destructor.as_ref()
    }?;
    Some(interp.oo.name_of(m.body).to_string())
}

fn register_object_command(interp: &mut Interp, key: &str, func: crate::command::CommandFunc) {
    // X5 facet 迁移：对象命令注册面 = objects 子表（`info cmdtype`
    // = `object` 族）——原 commands 表混装 object/native 两 facet 的
    // 建模缺陷随迁消除。
    if interp.cmd.object_insert(key.to_string(), func).is_none() {
        interp.note_new_command(key);
    }
    // 内存批（task/oomem）：per-instance 的 command_categories/
    // command_meta 条目不再写（每实例 3 个表 × ~100B 是 ooperf 后第
    // 二大常驻面）。可见面走补查：
    // - usage/help：`command_usage`/`command_help` 对对象键回固定文本；
    // - category：`command_category()` 对对象键回 Extension。
    interp.invalidate(InvalidationReason::TableMutated);
}

fn register_oo_command(
    interp: &mut Interp,
    key: &str,
    usage: &'static str,
    func: crate::command::CommandFunc,
) {
    if interp.cmd.builtin_insert(key.to_string(), func).is_none() {
        interp.note_new_command(key);
    }
    interp
        .command_categories
        .insert(key.to_string(), crate::command::CommandCategory::Extension);
    interp.command_meta.insert(
        key.to_string(),
        crate::command::CommandMeta {
            usage,
            help: "TclOO command",
            split: None,
        },
    );
    interp.invalidate(InvalidationReason::TableMutated);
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
/// 注册序 = tclsh 源级两段 C 表序（tclOO.c defineCmds[] 字母序 +
/// tclOODefineCmds.c slots[] 追加段 filter/mixin/superclass/variable）
/// ——模拟哈希（tcl_order）在此序上重放出 oracle oo4 p5 清单。
/// `property` 是 rtcl 扩展（oo::configurable 面），**不入**
/// ::oo::define/::oo::objdefine 命名空间（oracle 无此命令；define 体
/// 经 defwords 词表仍可用）。
const DEFINE_WORDS: &[&str] = &[
    "classmethod",
    "constructor",
    "definitionnamespace",
    "deletemethod",
    "destructor",
    "export",
    "forward",
    "initialise",
    "initialize",
    "method",
    "private",
    "renamemethod",
    "self",
    "unexport",
    "filter",
    "mixin",
    "superclass",
    "variable",
];
/// Slot words: implemented by `::oo::Slot` instance objects.
const DEFINE_SLOTS: &[&str] = &["mixin", "superclass", "variable", "filter"];
/// 注册序 = tclsh objdefCmds[]（字母序）+ slots[] 追加段
/// （objdefine::filter/mixin/variable）——oo22 k5 钉形重放。
const OBJDEFINE_WORDS: &[&str] = &[
    "class",
    "deletemethod",
    "export",
    "forward",
    "method",
    "private",
    "renamemethod",
    "self",
    "unexport",
    "filter",
    "mixin",
    "variable",
];
const OBJDEFINE_SLOTS: &[&str] = &["filter", "variable", "mixin"];
/// `::oo::InfoClass` / `::oo::InfoObject` subcommand words, in the
/// namespace-table insertion order (== iteration order; replay-verified).
const INFOCLASS_ORDER: &[&str] = &[
    "instances",
    "mixins",
    "subclasses",
    "variables",
    "definition",
    "filters",
    "methodtype",
    "call",
    "forward",
    "superclasses",
    "constructor",
    "destructor",
    "methods",
    "properties",
    "definitionnamespace",
];
const INFOOBJECT_ORDER: &[&str] = &[
    "mixins",
    "definition",
    "filters",
    "variables",
    "methodtype",
    "call",
    "forward",
    "isa",
    "namespace",
    "methods",
    "vars",
    "class",
    "creationid",
    "properties",
];

/// Create the core classes and commands.  Called once from `Interp::new`.
pub(crate) fn init(interp: &mut Interp) {
    interp.ensure_ns_path("::oo");
    // X5（oracle 钉形 2026-12-07）：::oo 导出面 = `[a-z]*`——
    // `namespace path ::oo; class create X` 的裸词解析（N11）与
    // `namespace import ::oo::class`（oracle probe --6--）都自本面走。
    if let Some(info) = interp.ns.namespaces.get_mut("::oo") {
        info.export_patterns = vec!["[a-z]*".to_string()];
    }
    // 2c (tclOO.c:904 `++fPtr->tsdPtr->nsCount`): 同一解释器树的子解释器
    // 从父树已消耗的 ObjN 计数续排（根 interp base=0 → Obj1..19；首子 interp
    // 在 1 个用户对象后 base=20 → Obj21..39，首个用户对象 = Obj40）。
    let base = interp.oo.cur_obj_id();
    let boot_ns = |offset: usize| format!("::oo::Obj{}", base + offset);
    // ::oo child-namespace insertion order — solved (specs/tclhash fit
    // machinery) to reproduce tclsh 8.6.17's `namespace children ::oo` in
    // BOTH the fresh-boot state (15 children) and the oo4 x2 state (33
    // children after user objects); replay-verified.
    for ns in [
        boot_ns(7),
        boot_ns(6),
        "::oo::define".to_string(),
        boot_ns(10),
        "::oo::Helpers".to_string(),
        boot_ns(9),
        boot_ns(2),
        "::oo::InfoObject".to_string(),
        "::oo::InfoClass".to_string(),
        boot_ns(5),
        boot_ns(1),
        boot_ns(3),
        boot_ns(8),
        "::oo::objdefine".to_string(),
        boot_ns(4),
    ] {
        interp.ensure_ns_path(&ns);
    }

    // ::oo::object — the root class.  `destroy` is its own (core) method so
    // that `info class methods oo::object` shows it and every instance's
    // must-be list ends with `destroy`.  TIP524 锁定值：oo::object 的
    let metaclass_id = interp.oo.intern_name("::oo::class");
    // instance 定义命名空间锁在 ::oo::objdefine（oo-42.3）。
    let mut root = ClassPart {
        defns_instance: Some("::oo::objdefine".to_string()),
        ..Default::default()
    };
    // D-43⑤ + oo-17 机制映射（tclOO.c objMethods[] 的 DCM visibility=
    // false）：核心方法 = 第三可见性位（scope-0 internal，exported=
    // false + private=false）——不入 -scope private 桶（真私有）、仅
    // legacy -private 与 -scope unexported 可见（oo17b 探针矩阵）。
    // 插入序 = objMethods[] 声明序（哈希序重放单源）。
    const CORE_METHODS: [(&str, bool); 6] = [
        ("<cloned>", false),
        ("destroy", true),
        ("eval", false),
        ("unknown", false),
        ("variable", false),
        ("varname", false),
    ];
    for (core, exported) in CORE_METHODS {
        let mut md = builtin_method(interp, "");
        md.kind = MethodKind::Builtin(core);
        md.exported = exported;
        root.methods.push((core.to_string(), md));
    }
    let root_ns_str = boot_ns(1);
    let root_ns = interp.oo.intern_name(&root_ns_str);
    let oid = interp.oo.intern_name("::oo::object");
    interp.oo.obj_insert(
        "::oo::object",
        OoObject::new_class(root_ns, base + 1, metaclass_id, root),
    );
    interp.oo.creation_order.push(oid);
    interp.oo.record_ns_insert(&root_ns_str);
    interp.oo.ns_to_owner.insert(root_ns, oid);

    // ::oo::class — the metaclass.  Its instances are every class object:
    // the bootstrap trio (oo::object, oo::class, oo::Slot — creation
    // order, `info class instances oo::class` oracle) plus all user
    // classes (classes resolve to the metaclass via object_class_of).
    let mut metaclass = ClassPart {
        superclasses: vec!["::oo::object".to_string()],
        // TIP524 锁定值：oo::class 的 class 定义命名空间锁在
        // ::oo::define（oo-42.6/42.7）。
        defns_class: Some("::oo::define".to_string()),
        ..Default::default()
    };
    // clsMethods[]（tclOO.c）声明序（哈希序重放单源）：`<cloned>` /
    // `createWithNamespace` = scope-0 internal（visibility=false）。
    const CLASS_METHODS: [(&str, bool); 4] = [
        ("<cloned>", false),
        ("create", true),
        ("new", true),
        ("createWithNamespace", false),
    ];
    for (core, exported) in CLASS_METHODS {
        let mut md = builtin_method(interp, "");
        md.kind = MethodKind::Builtin(core);
        md.exported = exported;
        metaclass.methods.push((core.to_string(), md));
    }
    let cls_ns_str = boot_ns(2);
    let cls_ns = interp.oo.intern_name(&cls_ns_str);
    interp.oo.obj_insert(
        "::oo::class",
        OoObject::new_class(cls_ns, base + 2, metaclass_id, metaclass),
    );
    interp.oo.creation_order.push(metaclass_id);
    interp.oo.record_ns_insert(&cls_ns_str);
    interp.oo.ns_to_owner.insert(cls_ns, metaclass_id);

    // ::oo::Slot — the slot class tclsh ships as a direct subclass of
    // oo::object.  Its exported methods are the six slot operations
    // (-prepend/-remove/-clear/-appendifnew/-set/-append, oracle sl1
    // order); its instances are the eleven slot objects below (creation
    // order = tclsh's `info class instances oo::Slot`).
    // 注册序 = oracle `info class methods oo::Slot`（oo21 sl1 钉形
    // 2026-12-04）。
    //
    // oo-34 机制映射（tclOODefineCmds.c TclOODefineSlots/slotMethods[]）：
    // 类级成员 = 6 个 PUBLIC 槽操作 + Get/Resolve/Set/unknown（scope-0
    // internal，Slot_Unimplemented/Slot_Resolve/Slot_Unknown 系）+
    // --default-operation forward（scope-0 internal，`my -append`）+
    // `unexport destroy`（UnexportMethod 的 blank record：hidden 面——
    // 公用 -all 清单遮蔽更深实现，oo-34.3 钉形）。成员面驱动
    // `info class methods oo::Slot` 的 scope 矩阵（oo17b/oo34 探针）。
    let slot_op = |n: &'static str| MethodDef {
        kind: MethodKind::Slot(n),
        ..plain_method(interp)
    };
    fn slot_core(interp: &Interp, n: &'static str) -> MethodDef {
        let mut md = builtin_method(interp, "");
        md.kind = MethodKind::Slot(n);
        md.exported = false;
        md
    }
    // 插入序 = oracle slotMethods[] 声明序 + --default-operation
    // forward + UnexportMethod(destroy) blank record（哈希序重放的
    // 插入序单源——oo21 sl1 钉形）。
    let mut slot_methods = vec![
        ("Get".to_string(), slot_core(interp, "Get")),
        ("Resolve".to_string(), slot_core(interp, "Resolve")),
        ("Set".to_string(), slot_core(interp, "Set")),
        ("-append".to_string(), slot_op("-append")),
        ("-appendifnew".to_string(), slot_op("-appendifnew")),
        ("-clear".to_string(), slot_op("-clear")),
        ("-prepend".to_string(), slot_op("-prepend")),
        ("-remove".to_string(), slot_op("-remove")),
        ("-set".to_string(), slot_op("-set")),
        ("unknown".to_string(), slot_core(interp, "unknown")),
        (
            "--default-operation".to_string(),
            MethodDef {
                kind: MethodKind::Forward {
                    cmd: "my".to_string(),
                    prefix: vec!["-append".to_string()],
                },
                ..plain_method(interp)
            },
        ),
    ];
    for md in &mut slot_methods {
        if matches!(md.1.kind, MethodKind::Forward { .. }) {
            md.1.exported = false;
        }
    }
    let slot_ns_str = boot_ns(3);
    let slot_ns = interp.oo.intern_name(&slot_ns_str);
    let sid = interp.oo.intern_name("::oo::Slot");
    interp.oo.obj_insert(
        "::oo::Slot",
        OoObject::new_class(
            slot_ns,
            base + 3,
            metaclass_id,
            ClassPart {
                superclasses: vec!["::oo::object".to_string()],
                methods: slot_methods,
                // UnexportMethod(slotCls, "destroy")——blank record =
                // rtcl 的 hidden 面（公用 -all 遮蔽 + 公用链截断）。
                hidden: vec!["destroy".to_string()],
                ..Default::default()
            },
        ),
    );
    interp.oo.creation_order.push(sid);
    interp.oo.record_ns_insert(&slot_ns_str);
    interp.oo.ns_to_owner.insert(slot_ns, sid);

    // The eleven slot objects (instances of ::oo::Slot, namespaces
    // Obj4..14 — tclsh 9.1 burns Obj1..Obj14 on object+class+Slot+11
    // slots, then Obj15..Obj19 on singleton/SingletonInstance/abstract/
    // configuresupport::configurable/configurable (created below); the
    // first user object is ::oo::Obj20).  Creation order (drives
    // `info class instances oo::Slot` — oo-34.2 的 11 元清单含 4 个
    // configuresupport property slot) — their COMMAND registration notes
    // land at the definition word positions below.
    //
    // oo-34 机制映射（TclOODefineSlots 的逐 slot 段）：每个 slot 对象
    // 自有 Get/Set（SlotAccessor，getterType/setterType），mixin/
    // superclass 槽另有 Resolve（resolverType = Slot_ResolveClass）与
    // --default-operation forward（`my -set`，defaultOp 非空者）；其余
    // 槽走 ::oo::Slot 类级 --default-operation（`my -append`）。
    // methodtype 形 `core method: <slot 名> Getter|Setter|Resolver`
    // （oo34 钉形）。
    fn slot_accessor(interp: &Interp, kid: u32, which: u8, word: &'static str) -> MethodDef {
        let mut md = plain_method(interp);
        md.kind = MethodKind::SlotAccessor {
            slot: kid,
            word,
            which,
        };
        md.exported = false;
        md
    }
    fn slot_defop(interp: &Interp, target: &'static str) -> MethodDef {
        let mut md = plain_method(interp);
        md.kind = MethodKind::Forward {
            cmd: "my".to_string(),
            prefix: vec![target.to_string()],
        };
        md.exported = false;
        md
    }
    let slots: [(&str, usize, &str, bool); 11] = [
        ("::oo::define::filter", 4, "filter", false),
        ("::oo::define::mixin", 5, "mixin", true),
        ("::oo::define::superclass", 6, "superclass", true),
        ("::oo::define::variable", 7, "variable", false),
        ("::oo::objdefine::filter", 8, "filter", false),
        ("::oo::objdefine::mixin", 9, "mixin", true),
        ("::oo::objdefine::variable", 10, "variable", false),
        (
            "::oo::configuresupport::readableproperties",
            11,
            "readableproperties",
            false,
        ),
        (
            "::oo::configuresupport::writableproperties",
            12,
            "writableproperties",
            false,
        ),
        (
            "::oo::configuresupport::objreadableproperties",
            13,
            "objreadableproperties",
            false,
        ),
        (
            "::oo::configuresupport::objwritableproperties",
            14,
            "objwritableproperties",
            false,
        ),
    ];
    // ::oo::configuresupport — 9.1 boot 即建的 ns（tclOO.c
    // InitFoundation），4 个 property slot 对象住在这里。
    interp.ensure_ns_path("::oo::configuresupport");
    let slot_class_id = interp.oo.intern_name("::oo::Slot");
    for (key, offset, word, resolver) in slots {
        let ns_str = boot_ns(offset);
        let nid = interp.oo.intern_name(&ns_str);
        let kid = interp.oo.intern_name(key);
        let mut obj = OoObject::new(nid, base + offset, slot_class_id);
        if !word.is_empty() {
            let mut methods: Vec<(String, MethodDef)> = vec![
                (
                    "Get".to_string(),
                    slot_accessor(interp, kid, SLOT_GETTER, word),
                ),
                (
                    "Set".to_string(),
                    slot_accessor(interp, kid, SLOT_SETTER, word),
                ),
            ];
            if resolver {
                methods.push((
                    "Resolve".to_string(),
                    slot_accessor(interp, kid, SLOT_RESOLVER, word),
                ));
                methods.push((
                    "--default-operation".to_string(),
                    slot_defop(interp, "-set"),
                ));
            }
            obj.extra_mut().methods = methods;
        }
        interp.oo.obj_insert(key, obj);
        interp.oo.ns_to_owner.insert(nid, kid);
        interp.oo.creation_order.push(kid);
        interp.oo.record_ns_insert(&ns_str);
        if !word.is_empty() {
            interp
                .oo
                .slot_words
                .insert(key.to_string(), word.to_string());
        }
    }

    // TIP 558 configuresupport 槽对象命令（tclOODefineCmds.c
    // TclOODefineSlots 的 slot 对象——定义词路由按**全名命令**解析：
    // `oo::define C ::oo::configuresupport::readableproperties -set …`
    // 的词 = 槽对象命令本身，非 ::oo::define:: 词位）。
    for key in [
        "::oo::configuresupport::readableproperties",
        "::oo::configuresupport::writableproperties",
        "::oo::configuresupport::objreadableproperties",
        "::oo::configuresupport::objwritableproperties",
    ] {
        register_object_command(interp, key, cmd_oo_slot);
    }

    // Tcl 9.1 `Tcl_OOInit` package version variables (`oo-0.9`).
    interp.global_insert("oo::version".to_string(), Value::from_str("1.3"));
    interp.global_insert("oo::patchlevel".to_string(), Value::from_str("1.3.1"));

    // ::oo commands, in the ::oo namespace-table insertion order
    // (tclhash replay of `info commands ::oo::*`).
    register_oo_command(
        interp,
        "::oo::UnknownDefinition",
        "?arg ...?",
        cmd_oo_unknown_definition,
    );
    // 定义语境 ns 的 unknown 处理器（tclOO.c InitFoundation：
    // Tcl_SetNamespaceUnknownHandler(define/objdef, ::oo::UnknownDefinition)
    // ——oo-1.11-1.16 缩写机制的机制面：定义脚本内未知命令按当前定义
    // ns 的命令表做唯一前缀匹配）。
    interp.ns.ns_unknown.insert(
        "::oo::define".to_string(),
        "::oo::UnknownDefinition".to_string(),
    );
    interp.ns.ns_unknown.insert(
        "::oo::objdefine".to_string(),
        "::oo::UnknownDefinition".to_string(),
    );
    register_object_command(interp, "::oo::class", cmd_oo_object);
    register_oo_command(
        interp,
        "::oo::objdefine",
        "objectName arg ?arg ...?",
        cmd_oo_objdefine,
    );
    register_oo_command(
        interp,
        "::oo::InfoClass",
        "subcommand ?arg ...?",
        cmd_oo_infoclass,
    );
    register_object_command(interp, "::oo::Slot", cmd_oo_object);
    register_object_command(interp, "::oo::object", cmd_oo_object);
    register_oo_command(
        interp,
        "::oo::define",
        "className arg ?arg ...?",
        cmd_oo_define,
    );
    register_oo_command(
        interp,
        "::oo::copy",
        "sourceName ?targetName? ?targetNamespace?",
        cmd_oo_copy,
    );
    register_oo_command(
        interp,
        "::oo::InfoObject",
        "subcommand ?arg ...?",
        cmd_oo_infoobject,
    );
    register_oo_command(interp, "::oo::DelegateName", "class", cmd_oo_delegate_name);
    register_oo_command(interp, "::tcl::oo::def", "word ?arg ...?", cmd_oo_def);

    // Definition words as native commands in ::oo::define / ::oo::objdefine
    // (tclsh: `info procs ::oo::define::*` is empty), in the namespace
    // table insertion order; slot words register their slot OBJECT's
    // command (cmd_oo_slot) at the word's position.
    for word in DEFINE_WORDS {
        // perf-lint:expect(PERF012, reason = "once-per-command dispatch key construction")
        let key = format!("::oo::define::{}", word);
        if DEFINE_SLOTS.contains(&word) {
            register_object_command(interp, &key, cmd_oo_slot);
        } else {
            register_define_word(interp, "::oo::define", word);
        }
    }
    // rtcl 扩展 property（oo::configurable 体路径）——注册为命令但
    // **对清单隐藏**（oracle `info commands ::oo::define::*` 无此名；
    // oo_hidden_ns_cmds 摘除）。
    register_define_word(interp, "::oo::define", "property");
    interp
        .oo
        .oo_hidden_ns_cmds
        .insert("::oo::define::property".to_string());
    interp
        .oo
        .oo_hidden_ns_cmds
        .insert("::oo::objdefine::property".to_string());
    for word in OBJDEFINE_WORDS {
        // perf-lint:expect(PERF012, reason = "once-per-command dispatch key construction")
        let key = format!("::oo::objdefine::{}", word);
        if OBJDEFINE_SLOTS.contains(&word) {
            register_object_command(interp, &key, cmd_oo_slot);
        } else {
            register_define_word(interp, "::oo::objdefine", word);
        }
    }
    register_define_word(interp, "::oo::objdefine", "property");

    // ::oo::Helpers — self/next/nextto (nextto newly implemented).
    register_oo_command(
        interp,
        "::oo::Helpers::nextto",
        "className ?arg ...?",
        cmd_oo_nextto,
    );
    // 9.1 Helpers 增补（tclOO.c helpCmds[]：callback/mymethod 同实现、
    // link 对象 ns 变量链接）。
    register_oo_command(
        interp,
        "::oo::Helpers::callback",
        "cmd ?arg ...?",
        cmd_oo_callback,
    );
    register_oo_command(
        interp,
        "::oo::Helpers::mymethod",
        "name ?arg ...?",
        cmd_oo_mymethod,
    );
    register_oo_command(interp, "::oo::Helpers::link", "?name...?", cmd_oo_link);
    register_oo_command(
        interp,
        "::oo::Helpers::self",
        "subcommand ?arg ...?",
        cmd_oo_self,
    );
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
        // perf-lint:expect(PERF012, reason = "once-per-command dispatch key construction")
        let key = format!("::oo::InfoClass::{}", word);
        register_oo_command(interp, &key, "?arg ...?", cmd_oo_infoclass_sub);
        interp.oo.slot_words.insert(key, word.to_string());
    }
    for word in INFOOBJECT_ORDER {
        // perf-lint:expect(PERF012, reason = "once-per-command dispatch key construction")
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
    // tclOO.c:153-159/666-681:
    // - ::oo::singleton 定义 `new`（exported）并 unexport `create` /
    //   `createWithNamespace`（hidden 遮蔽）；
    // - ::oo::SingletonInstance 定义 `<cloned>`（scope-0 internal）与
    //   `destroy`（exported）——单源阻止单例销毁与克隆（TCL OO SINGLETON）。
    let extra_classes: [(&str, usize, &str); 5] = [
        ("::oo::singleton", 15, "::oo::class"),
        ("::oo::SingletonInstance", 16, "::oo::object"),
        ("::oo::abstract", 17, "::oo::class"),
        ("::oo::configuresupport::configurable", 18, "::oo::object"),
        ("::oo::configurable", 19, "::oo::class"),
    ];
    for (key, offset, superclass) in extra_classes {
        let ns_str = boot_ns(offset);
        let nid = interp.oo.intern_name(&ns_str);
        let kid = interp.oo.intern_name(key);
        let mut cls_part = ClassPart {
            superclasses: vec![superclass.to_string()],
            ..Default::default()
        };
        if key == "::oo::singleton" {
            let mut m_new = builtin_method(interp, "new");
            m_new.exported = true;
            cls_part.methods.push(("new".to_string(), m_new));
            cls_part.hidden.push("create".to_string());
            cls_part.hidden.push("createWithNamespace".to_string());
        } else if key == "::oo::SingletonInstance" {
            let mut m_cloned = builtin_method(interp, "singleton_cloned");
            m_cloned.exported = false;
            let mut m_destroy = builtin_method(interp, "singleton_destroy");
            m_destroy.exported = true;
            cls_part.methods.push(("<cloned>".to_string(), m_cloned));
            cls_part.methods.push(("destroy".to_string(), m_destroy));
        }
        interp.oo.obj_insert(
            key,
            OoObject::new_class(nid, base + offset, metaclass_id, cls_part),
        );
        interp.oo.ns_to_owner.insert(nid, kid);
        interp.oo.creation_order.push(kid);
        interp.oo.record_ns_insert(&ns_str);
        register_object_command(interp, key, cmd_oo_object);
    }

    // tclsh 9.1 的 ObjN 计数器在用户代码前消耗 19 个（object/class/
    // Slot=1..3、11 个 slot=4..14、singleton 系 5 个=15..19）。根 interp
    // 首个用户对象为 ::oo::Obj20；子 interp 从父树计数续排（tclOO.c:904）。
    interp.oo.ns_counter.set(base + 19);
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
pub(super) fn plain_method(interp: &Interp) -> MethodDef {
    MethodDef {
        private: false,
        params: Vec::new().into(),
        body: interp.oo.empty_id,
        exported: true,
        kind: MethodKind::Tcl,
        proc_memo: fresh_memo(),
        head_cache: RefCell::new(None),
        src: None,
    }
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
            eval_err(
                "oo::class create W {variable wx; method get {} {return $wx}}; W create w; w get"
            ),
            "can't read \"wx\": no such variable"
        );
    }

    #[test]
    fn test_oo_define_script_frames() {
        let mut interp = Interp::new();
        let r = interp.eval("catch {oo::define oo::object {error foo}} msg; set errorInfo");
        let out = r.unwrap().as_str().to_string();
        assert!(
            out.contains("(in definition script for class \"::oo::object\" line 1)"),
            "{out}"
        );
        assert!(
            out.contains("invoked from within\n\"oo::define oo::object {error foo}\""),
            "{out}"
        );
    }
}
