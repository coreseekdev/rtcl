//! The `interp` command: child interpreters, on tclsh's model.
//!
//! - `interp create ?-safe? ?--? ?path?` — a new interpreter, and a command
//!   of its own name for it (`$path eval …`, `$path hide …`, ...).  A path
//!   is a list of names on the way down: `{a b}` is `b` in `a`; the empty
//!   path is the interpreter running the command.
//! - `interp delete / exists / slaves / eval / issafe / recursionlimit /
//!   marktrusted / debug`;
//! - `interp hide / expose / hidden / invokehidden`: a hidden command is
//!   out of every table an invocation resolves through — the interpreter's
//!   own scripts get `invalid command name` — until it is exposed again;
//!   only the master's `interp invokehidden` reaches it meanwhile;
//! - `interp create -safe`: the commands that reach outside the
//!   interpreter start out hidden, without `env`, the platform's identity
//!   and the standard channels; its `interp` makes safe children only and
//!   refuses `hide`, `expose`, `invokehidden`, `marktrusted` and a new
//!   recursion limit; a child of a safe interpreter is safe too;
//! - `interp alias / aliases / target`: an alias runs its words in another
//!   interpreter — the master (`{}`), the slave itself, a sibling — and a
//!   loop of aliases is refused as it is made;
//! - `interp limit / bgerror / cancel / share / transfer` are in the option
//!   list and not built.
//!
//! Before this, every tclsh form of the command was a `wrong # args`, a
//! child interpreter came up with every command the parent has (`exec`
//! included), and nothing could be hidden from its scripts.

use std::rc::Rc;

use crate::command::{CommandCategory, CommandFunc};
use crate::error::{Error, Result};
use crate::interp::tip280::CmdFrameKind;
use crate::interp::util;
use crate::interp::varmap::FxHashedMap;
use crate::interp::{EnsembleDef, Interp, InvalidationReason, ProcDef};
use crate::value::tcl_quote;
use crate::value::Value;

use super::list::strict_list;
use super::misc::{check, data_words, ge, need, nf, wa};

#[inline]
fn find_checked(interp: &mut Interp, path: &str) -> Result<*mut Interp> {
    match interp.find(path) {
        Ok(p) => Ok(p),
        Err(f) => Err(f.raise(interp)),
    }
}

/// Raise a `Failure` in `interp` (expression form / `return Err` argument).
macro_rules! fail {
    ($interp:expr => $msg:expr, $code:expr) => {
        Failure::new($msg, $code).raise($interp)
    };
}

/// Raise a `Failure` and return it from the enclosing function.
macro_rules! bail {
    ($interp:expr => $msg:expr, $code:expr) => {
        return Err(fail!($interp => $msg, $code));
    };
}

/// Raise a `Failure` from a function that returns `Fallible`.
macro_rules! bailf {
    ($msg:expr => $code:expr) => {
        return Err(Failure::new($msg, $code));
    };
}

fn cmd_link_checked(interp: &mut Interp, key: &str, entry: CmdEntry) -> Fallible<()> {
    interp
        .cmd_link(key, entry)
        .map_err(|e| Failure::new(e.message_text(), "TCL COMMAND EXISTS"))
}

#[inline]
fn raise<T>(interp: &mut Interp, r: std::result::Result<T, Failure>) -> Result<T> {
    r.map_err(|f| f.raise(interp))
}

fn name_variants(name: &str) -> [String; 2] {
    [name.to_string(), format!("::{}", name)]
}

/// Whether any command facet owns key `k`.
fn has_cmd_key(interp: &Interp, k: &str) -> bool {
    interp.cmd.builtin_contains(k)
        || interp.cmd.object_contains(k)
        || interp.cmd.proc_contains(k)
        || interp.cmd.ensemble_contains(k)
}

/// A command `interp hide` took out of an interpreter, kept for
/// `interp expose` and `interp invokehidden`.
#[derive(Clone)]
pub enum HiddenCmd {
    /// A built-in, with the name it went by — its arity errors name it.
    Builtin {
        func: CommandFunc,
        key: String,
    },
    Proc(Rc<ProcDef>),
    Ensemble(Rc<EnsembleDef>),
    /// OO 对象/类命令（X5 facet 迁移——hide/expose/invokehidden 全面）。
    Object(CommandFunc),
    /// X11 余段（oracle HID 76 钉形）：`tcl:*` 内部命令虚拟条目——rtcl
    /// 无此注册架构（ensemble 运行时分发），清单面纯注册（invokehidden
    /// 之 = invalid command，外部可见面等价）。
    Virtual,
}

/// An alias whose words run in another interpreter (`interp alias`):
/// where that interpreter is, seen from the one the alias lives in, and
/// the words — the target command, then its fixed arguments.
#[derive(Clone)]
pub struct CrossAlias {
    /// How many interpreters up the words run in (0: the same one), then
    /// the names down from there.
    pub up: usize,
    pub down: Vec<String>,
    pub words: Vec<String>,
}

/// Hidden from the start in a `-safe` interpreter: the **oracle 9.1 safe
/// 集**（X11/N7.3，2026-12-07 钉形——visible 95/hidden 76）：不安全面
/// （cd/exec/exit/file/glob/…）+ 其 `tcl:` 前缀内部分面（tcl:file:* 40
/// 项、tcl:process:*、tcl:unsupported:*、tcl:zipfs:*、tcl:clock:/
/// encoding:/info: 内部）+ zipfs/unload。原 rtcl 清单（auto_*/http/
/// job/signal/wait 旁路名）保留并集——rtcl 扩展面（超出 oracle 词表
/// 的进程/网络命令）继续按安全律隐藏。
const SAFE_HIDDEN: &str = include_str!("data/safe_hidden.txt");

struct InFlight {
    /// The interpreter whose table the child is out of, its name there,
    /// and the child.
    parent: *mut Interp,
    name: String,
    child: *mut Interp,
}

thread_local! {
    /// The interpreters taken out for an evaluation, each with the
    /// interpreter that holds it and its name there — the lowest frame
    /// first.
    static IN_FLIGHT: std::cell::Cell<Vec<InFlight>> = const { std::cell::Cell::new(Vec::new()) };
    /// Interpreters an alias invocation holds (oracle `Tcl_Preserve`/
    /// `Tcl_Release`, tclInterp.c): while the invocation's words run in
    /// the target — and until the post-call reads on it are done — its
    /// `Box` must stay readable even when those very words delete it
    /// (`interp-16.3`: the alias chain `ddd kill → xxx kill → kill {}`
    /// deletes the words' own target mid-call).  A deleted-here Box moves
    /// into [`PreservedInterp::boxed`] and drops when the last invocation
    /// releases.  An entry whose target is alive elsewhere (its table or
    /// an in-flight frame) only counts the invocations.
    static PRESERVED: std::cell::Cell<Vec<PreservedInterp>> =
        const { std::cell::Cell::new(Vec::new()) };
    /// Deleted interpreter boxes that still have an in-flight evaluation in
    /// their subtree: kept alive until the last such evaluation unwinds
    /// (`interp-16.1`: deleting `xxx` while `{xxx yyy}` is being evaluated).
    static DEFERRED: std::cell::Cell<Vec<Box<Interp>>> = const { std::cell::Cell::new(Vec::new()) };
}

struct PreservedInterp {
    ptr: usize,
    count: usize,
    boxed: Option<Box<Interp>>,
}

/// Hold `target` against dropping for one alias invocation (and its
/// post-call reads).  Pairs with [`PreserveGuard`]'s release.
fn preserve(target: *mut Interp) {
    let key = target as usize;
    PRESERVED.with(|slot| {
        let mut v = slot.take();
        match v.iter_mut().find(|p| p.ptr == key) {
            Some(entry) => entry.count += 1,
            None => v.push(PreservedInterp {
                ptr: key,
                count: 1,
                boxed: None,
            }),
        }
        slot.set(v);
    });
}

/// Whether any invocation currently holds `target` — the delete path
/// checks this to divert the Box into the graveyard instead of dropping.
fn is_preserved(target: *mut Interp) -> bool {
    let key = target as usize;
    PRESERVED.with(|slot| {
        let v = slot.take();
        let found = v.iter().any(|p| p.ptr == key);
        slot.set(v);
        found
    })
}

/// A deleted interpreter an invocation still holds: keep it readable
/// until the last invocation releases (oracle: `Tcl_DeleteInterp` on a
/// preserved interp defers the free to `Tcl_Release`).
fn admit_preserved(target: *mut Interp, boxed: Box<Interp>) {
    let key = target as usize;
    let previous = PRESERVED.with(|slot| {
        let mut v = slot.take();
        let previous = v
            .iter_mut()
            .find(|p| p.ptr == key)
            .and_then(|entry| entry.boxed.replace(boxed));
        slot.set(v);
        previous
    });
    drop(previous);
}

/// The tree being dropped still holds preserved children in its tables:
/// lift each into the graveyard and cut its line to the tree (oracle: a
/// preserved interp survives its master's deletion, but the master link
/// is gone — nothing above it resolves any more).  Deeper preserved
/// descendants come out first, wherever they sit.
fn lift_preserved_children(tree: &mut Interp) {
    for slot in tree.sub.child_interps.values_mut() {
        let Some(mut child) = slot.take() else {
            continue;
        };
        let p = child.as_mut() as *mut Interp;
        lift_preserved_children(&mut child);
        if is_preserved(p) {
            child.sub.owner = std::ptr::null_mut();
            admit_preserved(p, child);
        }
    }
}

/// RAII over [`preserve`]: the release runs however the invocation ends.
struct PreserveGuard(*mut Interp);

impl PreserveGuard {
    fn new(target: *mut Interp) -> Self {
        preserve(target);
        Self(target)
    }
}

impl Drop for PreserveGuard {
    fn drop(&mut self) {
        let key = self.0 as usize;
        let removed = PRESERVED.with(|slot| {
            let mut v = slot.take();
            let removed = match v.iter().position(|p| p.ptr == key) {
                Some(i) if v[i].count > 1 => {
                    v[i].count -= 1;
                    None
                }
                Some(i) => Some(v.remove(i)),
                None => None,
            };
            slot.set(v);
            removed
        });
        drop(removed);
    }
}

/// Whether any active `with_child` frame references `box_ptr` or a box in
/// its subtree (via the owner chain stored on holder pointers).
fn deferred_holder_busy(box_ptr: *mut Interp) -> bool {
    IN_FLIGHT.with(|slot| {
        let v = slot.take();
        let busy = v.iter().any(|f| {
            for start in [Some(f.parent), Some(f.child)] {
                let mut cur = start;
                while let Some(p) = cur {
                    if p == box_ptr {
                        return true;
                    }
                    cur = owner_of(p);
                }
            }
            false
        });
        slot.set(v);
        busy
    })
}

/// Drop deferred boxes once no in-flight frame points into their subtree.
fn release_deferred_boxes() {
    loop {
        let victim = DEFERRED.with(|slot| {
            let mut v = slot.take();
            let idx = v
                .iter()
                .position(|b| !deferred_holder_busy(b.as_ref() as *const Interp as *mut Interp));
            let victim = idx.map(|i| v.remove(i));
            slot.set(v);
            victim
        });
        let Some(boxed) = victim else { break };
        drop(boxed);
    }
}

// Pointer discipline.  An interpreter is in its parent's table or — while
// it is being evaluated — in the hands of the [`with_child`] frame that took
// it out; [`IN_FLIGHT`] says which frame holds which.  Every pointer this
// module forms is to one or the other, is used only while the command that
// formed it runs (so that frame is on the stack), and is never stored where
// it could outlive that command.  The one pointer that is stored is
// `Interp::owner`, and it is good for as long as the interpreter it is in:
// a child lives inside its owner, and [`delete_child`] deletes no owner
// that has a child being evaluated.  [`PRESERVED`] is the one more place a
// Box may wait, under the same stack discipline: a pointer formed for an
// alias invocation is covered by that invocation's [`PreserveGuard`].

use super::super::cmd_table::CmdEntry;
use super::namespace::current_ns;
use crate::interp::error_code as ec;

/// An error to raise, with the errorCode to raise it with.  The handlers
/// below run with the child in hand and raise on the parent, so the code
/// travels with the message and is installed when it gets there.
#[derive(Debug)]
pub struct Failure {
    msg: String,
    code: Option<String>,
}

pub type Fallible<T> = std::result::Result<T, Failure>;

impl Failure {
    fn new(msg: impl Into<String>, code: &str) -> Self {
        Failure {
            msg: msg.into(),
            code: Some(code.to_string()),
        }
    }

    pub fn raise(self, interp: &mut Interp) -> Error {
        if let Some(code) = self.code {
            super::list::set_error_code(interp, &code);
        }
        ge(self.msg)
    }

    /// Raise it in `interp` as an error another interpreter raised: the
    /// errorInfo starts with the message alone, as a transferred one does.
    fn raise_in(self, interp: &mut Interp) -> Error {
        let e = self.raise(interp);
        interp.error_state.set_err_info(Some(e.message_text()));
        interp.error_state.set_err_fresh(false);
        e
    }
}

/// 变量读的子 interp 错误面：把 `read_var` 的错误换成可跨 interp
/// 上抛的 Failure（errorCode 取自子 interp 的 ::errorCode）。
fn child_read_failure(child: &Interp, e: &Error) -> Failure {
    let code = child
        .get_var("errorCode")
        .map(|v| v.as_str().to_string())
        .unwrap_or_else(|_| "NONE".to_string());
    Failure::new(e.message_text(), &code)
}

fn no_interp(path: &str) -> Failure {
    Failure::new(
        format!("could not find interpreter \"{}\"", path),
        &ec::lookup_interp(&tcl_quote(path)),
    )
}

// ── where an interpreter is ─────────────────────────────────────────────

/// The names on an interpreter's path: tclsh reads a path as a list, each
/// element a child's name on the way down.
fn path_names(path: &str) -> Fallible<Vec<String>> {
    crate::value::parse_list_full(path)
        .map(|names| names.iter().map(|v| v.as_str().to_string()).collect())
        .map_err(|e| Failure::new(e.message, e.code))
}

/// The value under `name`, or under its `::`-qualified spelling.
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
fn lookup<'a, T>(map: &'a FxHashedMap<String, T>, name: &str) -> Option<&'a T> {
    // N1（safe-7.x 钉形 2026-12-14）：`::` 限定的调用词（`::source`）的
    // **裸形**回退——别名注册键 = 创建词面（safe.tcl 的 `source`），
    // tclsh 的别名可达性走命令解析（:: 限定与裸名同一命令）；原形只
    // 探裸名 + `::name` 双形，漏 `::name` → 裸键臂。
    if let Some(rest) = name.strip_prefix("::") {
        if let Some(v) = map.get(rest.trim_start_matches(':')) {
            return Some(v);
        }
    }
    map.get(name)
        .or_else(|| util::with_joined_str("::", name, |k| map.get(k)))
}

/// The interpreter named `name` in `parent`'s table — or, while another
/// evaluation holds it, where that frame does.
fn child_of(parent: *mut Interp, name: &str) -> Option<*mut Interp> {
    // SAFETY: see the pointer discipline note.
    let in_table = unsafe { (*parent).sub.child_interps.get_mut(name) }
        .filter(|slot| slot.is_some())
        .map(|slot| &mut **slot.as_mut().expect("checked above") as *mut Interp);
    in_table.or_else(|| {
        IN_FLIGHT.with(|slot| {
            let v = slot.take();
            let child = v
                .iter()
                .rev()
                .find(|f| f.parent == parent && f.name == name)
                .map(|f| f.child);
            slot.set(v);
            child
        })
    })
}

/// The names of an interpreter's children — in its table and in flight
/// alike.
fn child_names(x: *mut Interp) -> Vec<String> {
    // SAFETY: see the pointer discipline note.
    let mut names: Vec<String> = unsafe { (*x).sub.child_interps.keys().cloned().collect() };
    IN_FLIGHT.with(|slot| {
        let mut v = slot.take();
        for f in v.iter().filter(|f| f.parent == x) {
            names.push(f.name.clone());
        }
        slot.set(v);
    });
    names
}

/// The interpreter a path names as seen from `origin`: no names is `origin`
/// itself, each name a child's on the way down.
pub fn locate(origin: *mut Interp, names: &[String]) -> Option<*mut Interp> {
    let mut cur = origin;
    for name in names {
        cur = child_of(cur, name)?;
    }
    Some(cur)
}

/// The interpreter whose table `child`'s is — the one it was made in.
fn owner_of(child: *mut Interp) -> Option<*mut Interp> {
    // SAFETY: see the pointer discipline note; an owner outlives what it
    // holds.
    let owner = unsafe { (*child).sub.owner };
    (!owner.is_null()).then_some(owner)
}

/// Where an alias's words run: `up` interpreters above `from`, then down
/// by name.
fn alias_target(from: *mut Interp, up: usize, down: &[String]) -> Option<*mut Interp> {
    let mut base = from;
    for _ in 0..up {
        base = owner_of(base)?;
    }
    locate(base, down)
}

/// The top of the family: the interpreter no other one holds.
fn chain_top(interp: &mut Interp) -> *mut Interp {
    chain_top_ptr(interp as *mut Interp)
}

/// [`chain_top`] from a raw pointer (the event loop's dispatch point
/// walks the owner chain under the same discipline/SAFY note as every
/// pointer this module forms).
pub fn chain_top_ptr(interp: *mut Interp) -> *mut Interp {
    let mut cur = interp;
    while let Some(owner) = owner_of(cur) {
        cur = owner;
    }
    cur
}

/// `f` over every interpreter reachable from `root` — itself, then its
/// children in its table and in flight alike, recursively.  `trail` is the
/// interpreters from `root` down to the one `f` is called with, `path`
/// their names.
fn walk(
    root: *mut Interp,
    trail: &mut Vec<*mut Interp>,
    path: &mut Vec<String>,
    f: &mut dyn FnMut(&mut Interp, &[*mut Interp], &[String]),
) {
    trail.push(root);
    // SAFETY: see the pointer discipline note.
    let kids = unsafe {
        f(&mut *root, trail, path);
        child_names(root)
    };
    for name in kids {
        if let Some(child) = child_of(root, &name) {
            path.push(name);
            walk(child, trail, path, f);
            path.pop();
        }
    }
    trail.pop();
}

/// The names from `origin` down to `to`: none when it is `origin` itself;
/// `None` when `to` is neither `origin` nor below it.
pub fn path_down(origin: *mut Interp, to: *mut Interp) -> Option<Vec<String>> {
    if origin == to {
        return Some(Vec::new());
    }
    for name in child_names(origin) {
        if let Some(child) = child_of(origin, &name) {
            if let Some(mut rest) = path_down(child, to) {
                rest.insert(0, name);
                return Some(rest);
            }
        }
    }
    None
}

/// Run a command `f` in the interpreter at `path`.
///
/// While it runs, the child is out of its parent's table: the two are then
/// separate values, which is what lets the child's aliases call into other
/// interpreters.  A child that is already being evaluated (an alias in it
/// ran `interp eval` on it again) is reached where its evaluating frame
/// holds it.
pub fn with_child<R>(
    interp: &mut Interp,
    path: &str,
    f: impl FnOnce(&mut Interp) -> R,
) -> std::result::Result<R, Failure> {
    let names = path_names(path)?;
    with_child_names_text(interp, &names, path, f)
}

/// [`with_child`] with the path already split into names — the event
/// loop's dispatch point dispatches owner handles as name chains.
pub fn with_child_names<R>(
    interp: &mut Interp,
    names: &[String],
    f: impl FnOnce(&mut Interp) -> R,
) -> std::result::Result<R, Failure> {
    with_child_names_text(interp, names, &names.join(" "), f)
}

/// [`with_child_names`] with the error-message text for resolution
/// misses spelled separately (interp-command paths keep the original
/// spelling; event-dispatch owner chains never surface it).
fn with_child_names_text<R>(
    interp: &mut Interp,
    names: &[String],
    path_text: &str,
    f: impl FnOnce(&mut Interp) -> R,
) -> std::result::Result<R, Failure> {
    // No names: the interpreter running the command.
    if names.is_empty() {
        return Ok(f(interp));
    }
    let (name, parents) = names.split_last().expect("at least one name");
    let mut holder = interp as *mut Interp;
    for parent in parents {
        holder = child_of(holder, parent).ok_or_else(|| no_interp(path_text))?;
    }
    // SAFETY: `holder` is the interpreter the child's table is in — see
    // the pointer discipline note.
    let slot =
        unsafe { (*holder).sub.child_interps.get_mut(name) }.ok_or_else(|| no_interp(path_text))?;
    let Some(child) = child_of(holder, name) else {
        return Err(no_interp(path_text));
    };
    if slot.is_none() {
        // SAFETY: the frame that took the child owns it for the whole
        // evaluation and does not touch it until this call returns.
        return Ok(f(unsafe { &mut *child }));
    }
    let child = slot.take();
    let mut restore = Restore {
        holder,
        name: name.to_string(),
        child,
    };
    IN_FLIGHT.with(|slot| {
        let mut v = slot.take();
        v.push(InFlight {
            parent: holder,
            name: name.to_string(),
            child: &mut **restore.child.as_mut().expect("just taken") as *mut Interp,
        });
        slot.set(v);
    });
    Ok(f(restore.child.as_mut().expect("the frame holds it")))
}

/// Puts a taken child back (unless it was deleted while in flight, in which
/// case it is dropped safely here once its active frames unwind — Tcl 9.1
/// `Tcl_Preserve`/`Tcl_Release` semantics for `interp-16.0..16.3`), and drops
/// its in-flight record when the evaluation leaves.
struct Restore {
    holder: *mut Interp,
    name: String,
    child: Option<Box<Interp>>,
}

impl Drop for Restore {
    fn drop(&mut self) {
        let popped = IN_FLIGHT.with(|slot| {
            let mut v = slot.take();
            let popped = v.pop();
            slot.set(v);
            popped
        });
        drop(popped);
        {
            // SAFETY: `holder` is kept alive while this frame is in flight
            // (deferred boxes below stay in DEFERRED until no in-flight frame
            // references their subtree).
            let holder = unsafe { &mut *self.holder };
            if let Some(slot) = holder.sub.child_interps.get_mut(&self.name) {
                if slot.is_none() {
                    *slot = self.child.take();
                }
            }
        }
        // Otherwise `delete_child` already unlinked `self.name` from
        // `holder.sub.child_interps` while in-flight; dropping `self.child` here
        // completes the deferred destruction safely.
        drop(self.child.take());
        release_deferred_boxes();
    }
}

type ChildState = (Option<Value>, bool, Option<String>, bool);

fn finish_child(
    interp: &mut Interp,
    run: std::result::Result<(Result<Value>, ChildState), Failure>,
) -> Result<Value> {
    match run {
        Ok((Ok(v), _)) => {
            if interp.sub.deleted {
                interp.sub.deleted_check_armed = true;
            }
            Ok(v)
        }
        Ok((Err(e), state)) => {
            let (code, raised, info, fresh) = state;
            let info = info.or_else(|| e.message_text().into());
            interp.take_error(code, raised, info, fresh);
            if interp.sub.deleted {
                interp.sub.deleted_check_armed = true;
            }
            Err(e)
        }
        Err(failure) => {
            if interp.sub.deleted {
                interp.sub.deleted_check_armed = true;
            }
            Err(failure.raise(interp))
        }
    }
}

/// Run `f` on the interpreter at `path`; its error becomes `interp`'s as it
/// was there — the message, the errorCode, the errorInfo — as for
/// `interp eval`.
fn run_eval(
    interp: &mut Interp,
    path: &str,
    f: impl FnOnce(&mut Interp) -> Result<Value>,
) -> Result<Value> {
    let run = with_child(interp, path, |child| {
        let saved = child.error_start();
        let r = f(child);
        child.error_end(&r);
        let state = child.error_state();
        child.error_restore(saved);
        let r = match r {
            Err(e) if e.is_return() && child.num_levels == 0 => child.decode_proc_return(e),
            other => other,
        };
        (r, state)
    });
    finish_child(interp, run)
}

/// [`run_eval`] 的**无完成码物化**变体：oracle ChildInvokeHidden 的
/// 调用 = 命令分派（TclNRInvoke，无 EvalObjEx 的 UpdateReturnInfo
/// post）——隐藏命令穿出的 pending-TCL_RETURN（26.5：体里 proc 的
/// `return -code 2` 报 2）原样转交，不在本边界折算。
fn run_eval_raw_return(
    interp: &mut Interp,
    path: &str,
    f: impl FnOnce(&mut Interp) -> Result<Value>,
) -> Result<Value> {
    let run = with_child(interp, path, |child| {
        let saved = child.error_start();
        let r = f(child);
        child.error_end(&r);
        let state = child.error_state();
        child.error_restore(saved);
        (r, state)
    });
    finish_child(interp, run)
}

/// Run `f` on the interpreter at `path` and raise any failure on `interp`.
fn run<R>(
    interp: &mut Interp,
    path: &str,
    f: impl FnOnce(&mut Interp) -> Fallible<R>,
) -> Result<R> {
    match with_child(interp, path, f) {
        Ok(Ok(v)) => Ok(v),
        // Raised in the child, as tclsh does: its frames are the message,
        // and the command here is logged over them (`invoked from within`).
        Ok(Err(failure)) => Err(failure.raise_in(interp)),
        Err(failure) => Err(failure.raise(interp)),
    }
}

/// Read a value from the interpreter at the optional path word.
fn on_interp(
    interp: &mut Interp,
    path: Option<&Value>,
    f: impl FnOnce(&Interp) -> Value,
) -> Result<Value> {
    match path {
        None => Ok(f(interp)),
        Some(path) => run(interp, path.as_str(), |child| Ok(f(child))),
    }
}

// ── aliases ─────────────────────────────────────────────────────────────

/// An alias whose words run in another interpreter, when it is called:
/// the words run there, as the interpreter's own.
extern "Rust" fn cross_alias_dispatch(child: &mut Interp, args: &[Value]) -> Result<Value> {
    let name = args[0].as_str();
    let here = child as *mut Interp;
    // Resolve unqualified alias names inside the caller's current namespace
    // (e.g. `::tcltest::cleanupTests` calling `ReportToParent` which was
    // aliased as `::tcltest::ReportToParent` in `package.test`).
    let qualified = super::namespace::qualify(child.current_ns_name_str(), name);
    let (resolved_name, alias) =
        if let Some(a) = lookup(&child.sub.cross_aliases, &qualified).cloned() {
            (qualified, a)
        } else if let Some(a) = lookup(&child.sub.cross_aliases, name).cloned() {
            (name.to_string(), a)
        } else {
            return Err(Error::invalid_command(name));
        };
    let mut full: Vec<Value> = alias.words.iter().map(|w| Value::from_str(w)).collect();
    full.extend_from_slice(&args[1..]);
    // The interpreter it runs in is gone; the alias should have gone with
    // it, and does from now on.
    let Some(target) = alias_target(here, alias.up, &alias.down) else {
        child.remove_cross_alias(&resolved_name);
        return Err(Error::invalid_command(name));
    };
    // C38（9.1 钉形）：别名目标的 wrong-args 消息命令名 = **别名调用词**，
    // 目标解释器是父（{pc a b}）还是兄弟（{sc a b}）同形（tclsh 8.6 自己
    // 不一致——父目标写别名名、兄弟目标写目标名；9.1 统一为别名名；
    // 原 rtcl 一律目标名）。带前缀实参的别名：名字后**不带**参数表
    // （should be "x6"），无前缀的带目标参数表（should be "n6 a b"）。
    // 9.1 只改写 **proc 目标**的 wrong-args（内建目标的自我用词原样——
    // d21 a-sibling-err 钉形：alias → set 的报错仍是
    // "set varName ?newValue?"）。
    let name_only = alias.words.len() > 1;
    let head = alias.words.first().map(|w| w.as_str()).unwrap_or("");
    let (r, target_is_proc) = if target == here {
        (
            child.dispatch_values(&full),
            alias_target_head_is_proc(child, head),
        )
    } else {
        // The words may delete the very interpreter they run in — the
        // interp-16.3 torture (`ddd kill → xxx kill → kill {}` deletes
        // `xxx` mid-call): hold its `Box` until the post-call read below
        // is done (oracle preserves an alias's target for the duration
        // of the invocation — Tcl_Preserve/Tcl_Release in tclInterp.c).
        let _alive = PreserveGuard::new(target);
        let r = run_words(child, target, &full);
        // SAFETY: the preserve window keeps the Box readable even when the
        // words deleted the interpreter; `alias_target` handed the pointer
        // over through a live table this call.
        (r, alias_target_head_is_proc(unsafe { &*target }, head))
    };
    // 18.7-18.10（oracle TEBC checkInterp 非局部返回再武装律，γ2 批）：
    // 别名词（在别 interp）把**本 interp**删了——**下一条命令分派**
    // 才断（16.0/16.2 的脚本恰以该命令收尾 = 0 {}；18.7 的
    // `delme; dosomething` = 断；18.9/18.10 的 `set a 5` = 断）。
    if child.sub.deleted {
        child.sub.deleted_check_armed = true;
    }
    match r {
        Err(e) => {
            // 先冻结未渲染的 WrongNumArgs，防外层 fill_wrong_args 用别名名
            // 覆写已判放弃改写的带前缀别名（`alias c a_set1 {} set x; a_set1 y z`）。
            let frozen = match e {
                Error::WrongNumArgs {
                    command,
                    expected,
                    actual: _,
                    usage,
                } => {
                    let usage = usage.or_else(|| {
                        child
                            .cmd_meta_get(command.as_str())
                            .and_then(|m| (!m.usage.is_empty()).then(|| m.usage.into()))
                    });
                    Error::wrong_args_plain(&command, expected, &usage)
                }
                other => other,
            };
            let orig_msg = frozen.message_text().to_string();
            let mut rewritten: Option<Error> = None;
            if let Some(rest) = orig_msg.strip_prefix("wrong # args: should be \"") {
                let head_bare = head.trim_start_matches("::");
                let first_word = rest
                    .split([' ', '"'])
                    .next()
                    .unwrap_or("")
                    .trim_start_matches("::");
                if !name_only {
                    if first_word == head_bare {
                        rewritten = Some(rename_wrong_args(&frozen, name, false));
                    }
                } else if target_is_proc && first_word == head_bare {
                    rewritten = Some(rename_wrong_args(&frozen, name, true));
                } else if !target_is_proc {
                    // 多词内建目标（`alias a {} chan read`）：双子句形
                    //（`" or "`）每子句独立剥目标词前缀换别名调用词
                    //（9.1 alias TclInitRewriteEnsemble 累计——两子句头
                    // 同源；al-read 钉形）。未命中的子句原样保留。
                    let prefix_bare = alias.words.join(" ").trim_start_matches("::").to_string();
                    let qname = tcl_quote(name);
                    let joined = rest
                        .split("\" or \"")
                        .map(|clause| {
                            let bare = clause.trim_start_matches("::");
                            match bare.strip_prefix(prefix_bare.as_str()) {
                                Some(after) if after.starts_with(' ') || after.starts_with('"') => {
                                    format!("{qname}{after}")
                                }
                                _ => clause.to_string(),
                            }
                        })
                        .collect::<Vec<_>>()
                        .join("\" or \"");
                    if joined != rest {
                        rewritten = Some(Error::WrongArgsMsg(format!(
                            "wrong # args: should be \"{joined}"
                        )));
                    }
                }
            }
            if let Some(new_err) = rewritten {
                // 14.6/14.7（9.1 TclInitRewriteEnsemble 律，γ2 批）：已
                // 转移的 errorInfo **首行**同词改写（run_words 的跨解释
                // 帧转移先于本改写——原目标词首行残留在 info）。
                let new_msg = new_err.message_text().to_string();
                if let Some(info) = child.error_state.info_mut() {
                    if let Some(rest) = info.strip_prefix(orig_msg.as_str()) {
                        *info = format!("{}{}", new_msg, rest);
                    }
                }
                return Err(new_err);
            }
            Err(frozen)
        }
        other => other,
    }
}

/// 目标调用词头是否解析为 proc（9.1 的改写只对 proc 目标）。全局裸名 /
/// `::` 限定 / 当前 ns 限定三形。
pub fn alias_target_head_is_proc(interp: &Interp, head: &str) -> bool {
    if head.is_empty() {
        return false;
    }
    let qualified = super::namespace::qualify(interp.current_ns_name_str(), head);
    let dotted = format!("::{}", head);
    let keys = [head, dotted.as_str(), qualified.as_str()];
    keys.iter().any(|k| interp.cmd.proc_contains(*k))
}

/// 把 wrong-args 消息里的命令名改写为别名调用词（变体保持——
/// WrongArgsMsg/WrongNumArgs 的 -errorcode TCL WRONGARGS 不变）。
/// `name_only=true`（带前缀实参的别名）消息到名字为止；
/// `name_only=false` 同时改写多子句形（`" or "`，如 read/socket）。
pub fn rename_wrong_args(e: &Error, name: &str, name_only: bool) -> Error {
    const P: &str = "wrong # args: should be \"";
    let msg = e.message_text();
    let Some(rest) = msg.strip_prefix(P) else {
        return e.clone();
    };
    let qname = tcl_quote(name);
    let new_msg = if name_only {
        format!("{}{}\"", P, qname)
    } else {
        let joined = rest
            .split("\" or \"")
            .map(|clause| {
                clause.find(' ').or_else(|| clause.find('"')).map_or_else(
                    || clause.to_string(),
                    |sp| format!("{qname}{}", &clause[sp..]),
                )
            })
            .collect::<Vec<_>>()
            .join("\" or \"");
        format!("{P}{joined}")
    };
    match e {
        Error::WrongArgsMsg(_) => Error::WrongArgsMsg(new_msg),
        Error::WrongNumArgs {
            expected,
            actual,
            usage,
            ..
        } => Error::WrongNumArgs {
            command: qname,
            expected: *expected,
            actual: *actual,
            usage: usage.clone(),
        },
        Error::Msg(_) => Error::Msg(new_msg),
        // dispatch_values 的目标 proc wrong-args 是 Runtime 形（消息已
        // 预格式化）。
        Error::Runtime { code, .. } => Error::runtime(new_msg, *code),
        other => {
            let _ = new_msg;
            other.clone()
        }
    }
}

/// Run `words` in the interpreter at `target` on behalf of `source`.  The
/// words are the target's own to run — nothing is logged for them there —
/// and an error is `source`'s as it was there, for `source` to log the
/// alias call under as it logs any command that failed.
fn run_words(source: &mut Interp, target: *mut Interp, words: &[Value]) -> Result<Value> {
    // SAFETY: the caller found `target` through a table or the in-flight
    // records, both alive for this call — see the pointer discipline note.
    let target = unsafe { &mut *target };
    // Whatever an earlier error left in the target is put aside, to come
    // back when the words are done.
    let saved = target.error_start();
    // tclInterp.c：alias 目标词在目标解释器的**全局**上下文求值
    // （TCL_EVAL_INVOKE 的 lookupNsPtr = globalNsPtr）。只覆盖命令解析
    // 命名空间，不改变执行命名空间：成功调用看到调用方 current ns；
    // 未命中时 unknown 在 lookup ns 中运行（TEOV_NotFound 临时改
    // varFramePtr->nsPtr，parse-8.12/alias_ns）。
    let saved_lookup = target.cmd_lookup_ns.take();
    target.cmd_lookup_ns = Some(target.ns_root);
    let pierced_saved = crate::interp::call::proc_pierced_take();
    let r = target.dispatch_values(words);
    target.cmd_lookup_ns = saved_lookup;
    let pierced = crate::interp::call::proc_pierced_take();
    crate::interp::call::proc_pierced_restore(pierced_saved);
    // Tcl 9.1 `TclEvalObjv` at level #0 (`basic-50.1`): a plain `return ?val?`
    // (`level == 1 && ret_code == 0`) completes as `TCL_OK` with its value.
    // 26.3/26.5（γ2 批 2026-12-15）：其余完成码（return -code N 的
    // 2..5、break/continue、负码）**原样穿越**别名/隐藏命令边界——
    // oracle 的 EvalObjv(TCL_EVAL_INVOKE) 返回码经 Tcl_TransferResult
    // 直达源 interp（invokehidden retcode 2 → catch 2；Test -1 → -1）；
    // 脚本层（proc 体/catch 体）的 unexpected-result 折算在各自边界
    // （decode_proc_return/eval 体出口）承担，不在此处。proc 穿越标
    // 记在席（目标词里穿过了 proc 边界的 pending-TCL_RETURN——26.3
    // 形）则 (1,0) 也要原样走：那是还要穿本边界一档的 pending，不是
    // 裸 return 完成。
    let r = match r {
        Err(Error::ControlFlow {
            kind: crate::error::ControlFlow::Return,
            level: 1,
            ret_code: 0,
            value,
            ..
        }) if !pierced => Ok(value.unwrap_or_default()),
        other => other,
    };
    target.error_end(&r);
    if r.is_err() {
        // master 侧 ::errorCode 盖章：oracle 的 `return -options
        // -errorcode` 在 return 解码时即 Tcl_SetObjErrorCode（不等
        // catch 消费）——跨 interp 转移不豁免（alias 交叉调用的
        // d21 a-unknown-target 钉形：master EC = TCL LOOKUP COMMAND，
        // 不是 auto_load_index 父目录 open 失败的 POSIX 残影）。
        if let Err(Error::ControlFlow {
            error_code: Some(code),
            ..
        }) = &r
        {
            target.global_insert("errorCode".to_string(), Value::from_str(code));
        }
        source.take_error_state(target);
    }
    target.error_restore(saved);
    r
}

/// One alias on a chain of them: where its words run — in the interpreter
/// the alias lives in, or another one.
enum Hop {
    Here(Vec<String>),
    There(CrossAlias),
}

/// Two spellings of one command name (`set`, `::set`).
fn same_name(a: &str, b: &str) -> bool {
    a == b || a.strip_prefix("::") == Some(b) || b.strip_prefix("::") == Some(a)
}

/// tclsh's `TclPreventAliasLoop`: follow the chain of aliases from the
/// words of the alias being made; a chain that comes back to that alias is
/// a loop.
fn alias_would_loop(
    source: *mut Interp,
    name: &str,
    target: *mut Interp,
    words: &[String],
) -> bool {
    let mut cur = target;
    let mut words = words.to_vec();
    // Existing chains are loop-free, so the walk ends — unless it comes
    // back to the alias being made.  The cap only bounds it.
    for _ in 0..10_000 {
        let Some(head) = words.first() else {
            return false;
        };
        if cur == source && same_name(head, name) {
            return true;
        }
        // SAFETY: `cur` is an interpreter the caller found — see the
        // pointer discipline note.
        let Some(hop) = (unsafe { &*cur }).hop(head) else {
            return false;
        };
        match hop {
            Hop::Here(next) => words = next,
            Hop::There(alias) => {
                let Some(next) = alias_target(cur, alias.up, &alias.down) else {
                    return false;
                };
                cur = next;
                words = alias.words;
            }
        }
    }
    false
}

/// Remove the aliases in `x` whose words run in an interpreter that is
/// gone — `gone`, when one was just deleted; any, on a sweep.
fn drop_dangling(x: &mut Interp, trail: &[*mut Interp], gone: Option<*mut Interp>) {
    let dead: Vec<String> = x
        .sub
        .cross_aliases
        .iter()
        .filter(|(_, alias)| {
            if alias.up >= trail.len() {
                return true;
            }
            match locate(trail[trail.len() - 1 - alias.up], &alias.down) {
                None => true,
                Some(target) => gone == Some(target),
            }
        })
        .map(|(name, _)| name.clone())
        .collect();
    for name in dead {
        x.remove_cross_alias(&name);
    }
}

/// Deleting an interpreter deletes the aliases into it, wherever they are
/// (tclsh: the target records it keeps in its master).
fn forget_aliases(interp: &mut Interp, gone: Option<*mut Interp>) {
    let top = chain_top(interp);
    let here = interp as *mut Interp;
    let mut own: Option<Vec<*mut Interp>> = None;
    walk(top, &mut Vec::new(), &mut Vec::new(), &mut |x, trail, _| {
        if trail.last() == Some(&here) {
            // `interp` is handled below, through the live reference.
            own = Some(trail.to_vec());
            return;
        }
        drop_dangling(x, trail, gone);
    });
    if let Some(trail) = own {
        drop_dangling(interp, &trail, gone);
    }
}

/// `interp delete` of the interpreter `names` lead to; `path` is the path
/// as written, for the error.
/// 删除标记整树递归（含 lift 前的在飞子树）。
fn mark_deleted_recursive(interp: &mut Interp) {
    interp.sub.deleted = true;
    let mut kids: Vec<*mut Interp> = interp
        .sub
        .child_interps
        .values()
        .filter_map(|b| {
            b.as_ref()
                .map(|b| b.as_ref() as *const Interp as *mut Interp)
        })
        .collect();
    while let Some(k) = kids.pop() {
        // SAFETY: 树内 Box 活（delete_child 的 Box 处置窗内）。
        let kid = unsafe { &mut *k };
        kid.sub.deleted = true;
        kids.extend(kid.sub.child_interps.values().filter_map(|b| {
            b.as_ref()
                .map(|b| b.as_ref() as *const Interp as *mut Interp)
        }));
    }
}

fn delete_child(interp: &mut Interp, names: &[String], path: &str) -> Fallible<()> {
    let (name, parents) = names.split_last().expect("the caller checked for a name");
    let mut holder = interp as *mut Interp;
    for parent in parents {
        holder = child_of(holder, parent).ok_or_else(|| no_interp(path))?;
    }
    // SAFETY: see the pointer discipline note.
    let slot_exists = unsafe { (*holder).sub.child_interps.contains_key(name) };
    check!(!slot_exists => no_interp(path));
    let gone = child_of(holder, name);
    // 删除标记整树递归（oracle DELETED flag 级联）：在飞成员
    //（Box 随求值帧走，不在表槽）同样按指针标记——别名回程/interp
    // eval 回程见标即断（18.7-18.10，γ2 批）。
    if let Some(g) = gone {
        // SAFETY: child_of 交还的指针 = 表槽或 in-flight 记录的活 Box。
        mark_deleted_recursive(unsafe { &mut *g });
    }
    forget_aliases(interp, gone);
    // SAFETY: see the pointer discipline note.  If the child (or a descendant)
    // is currently in-flight (`slot.is_none()`), its owning `Restore` guard
    // keeps the `Box<Interp>` alive until its active evaluation unwinds, and
    // drops it on unwind once it sees the entry was unlinked here (`interp-16.*`).
    // If an alias invocation holds it, the Box moves into the preserve
    // graveyard and drops at the last release instead — the words that
    // deleted it may still be reading it (oracle Tcl_Preserve/Tcl_Release).
    let holder = unsafe { &mut *holder };
    if let Some(Some(boxed)) = holder.sub.child_interps.remove(name) {
        let mut boxed = boxed;
        let p = boxed.as_mut() as *mut Interp;
        if is_preserved(p) {
            admit_preserved(p, boxed);
        } else {
            // Preserved children still in this tree come out first — the
            // tree drops here, as it would have inside the parent's Box.
            lift_preserved_children(&mut boxed);
            if deferred_holder_busy(p) {
                DEFERRED.with(|slot| {
                    let mut v = slot.take();
                    v.push(boxed);
                    slot.set(v);
                });
            } else {
                drop(boxed);
            }
        }
    }
    // …and its command, under whatever name it goes by then (the table
    // is by command name).
    let cmd = holder
        .sub
        .interp_path_names
        .iter()
        .find(|(_, owned)| owned.as_str() == name)
        .map(|(cmd, _)| cmd.clone());
    if let Some(cmd) = cmd {
        holder.sub.interp_path_names.remove(&cmd);
        if holder
            .cmd
            .builtin_get(&cmd)
            .is_some_and(|f| std::ptr::fn_addr_eq(f, interp_path_command as CommandFunc))
        {
            holder.cmd.builtin_remove(&cmd);
            holder.cmd_category_remove(&cmd);
            holder.cmd_meta_remove(&cmd);
            holder.note_delete_command(&cmd);
        }
        holder.invalidate(InvalidationReason::TableMutated);
    }
    Ok(())
}

fn remove_command(child: &mut Interp, name: &str) {
    child.cmd.builtin_remove(name);
    child.cmd.proc_remove(name);
    child.note_delete_command(name);
}

/// tclsh's `Tcl_MakeSafe`: the commands that reach outside are hidden;
/// `env`, the platform's identity and the library paths are gone; and so
/// are the standard channels.  `clock` is safe to call but not as it is
/// built, so it becomes an alias to the master's — as in tclsh.
fn safe_escape_guard(child: &mut Interp) {
    // X11/N7.3：auto_* 族与 unknown 在 safe 解释器不存在；摘除以防止
    // unknown 的 auto-exec 回退。
    const REMOVED: [&str; 6] = [
        "auto_execok",
        "auto_import",
        "auto_load",
        "auto_load_index",
        "auto_qualify",
        "unknown",
    ];
    for name in REMOVED.into_iter().chain(["::unknown"]) {
        remove_command(child, name);
    }
    child.sub.is_safe = true;
    // init.tcl:90 safe 分支：exec 不可见 → auto_noexec 1。
    let _ = child.eval("if {[namespace which -command exec] eq \"\"} {set auto_noexec 1}");
    let _ = child.eval(
        "catch {unset env}; catch {unset tcl_platform(os)}; catch {unset tcl_platform(osVersion)}; \
         catch {unset tcl_platform(machine)}; catch {unset tcl_platform(user)}; \
         catch {unset tclDefaultLibrary}; catch {unset tcl_library}; catch {unset tcl_pkgPath}",
    );
    for name in ["stdin", "stdout", "stderr"] {
        child.channels.take(name);
    }
}

fn safe_command_mask(child: &mut Interp) {
    for name in SAFE_HIDDEN.split_whitespace() {
        if matches!(
            name,
            "auto_execok"
                | "auto_import"
                | "auto_load"
                | "auto_load_index"
                | "auto_qualify"
                | "unknown"
        ) {
            continue;
        }
        if name.starts_with("tcl:") {
            child
                .sub
                .hidden_cmds
                .insert(name.to_string(), HiddenCmd::Virtual);
            continue;
        }
        let _ = child.hide_command_truly(name, name);
    }
    // history/tclLog 在 safe 词表不是隐藏而是不存在。
    for name in ["history", "::history", "tclLog", "::tclLog"] {
        remove_command(child, name);
    }
    if child.has_command("clock") {
        let name = "clock".to_string();
        let _ = child.hide_command_truly(&name, &name);
        child.sub.cross_aliases.insert(
            name.clone(),
            CrossAlias {
                up: 1,
                down: Vec::new(),
                words: vec![name.clone()],
            },
        );
        child.cmd.builtin_insert(name.clone(), cross_alias_dispatch);
        child.note_new_command(&name);
        child.invalidate(InvalidationReason::TableMutated);
    }
    for line in BAD_ENSEMBLE_SUBS.lines() {
        let mut words = line.split_whitespace();
        let Some(ens) = words.next() else {
            continue;
        };
        for sub in words {
            let name = format!("tcl::{ens}::{sub}");
            let _ = child
                .cmd
                .builtin_insert(name.clone(), bad_ensemble_subcommand);
            child.note_new_command(&name);
        }
    }
    let _ = child.eval("catch {unset -nocomplain auto_noexec auto_path errorCode errorInfo}");
    child.invalidate(InvalidationReason::TableMutated);
}

fn make_safe(child: &mut Interp) {
    safe_escape_guard(child);
    safe_command_mask(child);
}

impl Interp {
    /// Safe escape skeleton only: no standard safe command hiding. Hosts
    /// use this together with an explicit file-command whitelist.
    pub fn apply_safe_escape_guard(&mut self) {
        safe_escape_guard(self);
    }

    /// Standard tclsh `-safe` command mask (hide/remove unsafe surface).
    pub fn apply_safe_command_mask(&mut self) {
        safe_command_mask(self);
    }
}

/// oracle 9.1 的非 safe ensemble unsafe 子命令面（tclCmdAH.c
/// tclEncodingImplMap / tclFileImplMap、tclClock.c tclClockImplMap、
/// tclProcess.c tclProcessImplMap、tclZipfs.c tclZipfsImplMap 的
/// unsafe 旗标位，逐名照抄）。
const BAD_ENSEMBLE_SUBS: &str = include_str!("data/bad_ensemble_subs.txt");

/// BadEnsembleSubcommand 对应物（tclBasic.c:1533）：安装键尾段 = 子命
/// 令名、中段 = ensemble 名（`tcl::file::isdirectory` → file/isdirectory）。
extern "Rust" fn bad_ensemble_subcommand(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let invoked = args.first().map(|v| v.as_str()).unwrap_or("");
    let rest = invoked.strip_prefix("tcl::").unwrap_or(invoked);
    let (ens, sub) = match rest.rsplit_once("::") {
        Some((e, s)) => (e, s),
        None => (rest, ""),
    };
    super::list::set_error_code(interp, ec::TCL_SAFE_SUBCOMMAND);
    Err(ge(format!(
        "not allowed to invoke subcommand {sub} of {ens}"
    )))
}

// ── hiding ──────────────────────────────────────────────────────────────

impl Interp {
    /// The interpreter a path names, as seen from this one.
    fn find(&mut self, path: &str) -> std::result::Result<*mut Interp, Failure> {
        let names = path_names(path)?;
        locate(self as *mut Interp, &names).ok_or_else(|| no_interp(path))
    }

    /// Whether a command goes by `name` here.
    fn has_command(&self, name: &str) -> bool {
        name_variants(name).iter().any(|k| has_cmd_key(self, k))
    }

    /// The alias `name` is, if it is one: where its words run.
    fn hop(&self, name: &str) -> Option<Hop> {
        if let Some(alias) = lookup(&self.sub.cross_aliases, name) {
            return Some(Hop::There(alias.clone()));
        }
        lookup(&self.aliases, name).map(|a| {
            Hop::Here(
                std::iter::once(a.target.clone())
                    .chain(a.prefix_args.iter().cloned())
                    .collect(),
            )
        })
    }

    /// `interp hide` on this interpreter: the command called `name` leaves
    /// `commands`, `procs` and `ensembles` — nothing an invocation resolves
    /// through keeps it — and is kept under `token` for `interp expose`
    /// and `interp invokehidden`.
    pub fn hide_command_truly(&mut self, name: &str, token: &str) -> Fallible<()> {
        if token.contains("::") {
            bailf!("cannot use namespace qualifiers in hidden command token (rename)" => "TCL VALUE HIDDENTOKEN");
        }
        let key = name_variants(name)
            .into_iter()
            .find(|k| has_cmd_key(self, k))
            .ok_or_else(|| {
                Failure::new(
                    format!("unknown command \"{}\"", name),
                    &ec::lookup_command(&tcl_quote(name)),
                )
            })?;
        if key.trim_start_matches(':').contains("::") {
            bailf!("can only hide global namespace commands (use rename then hide)" => "TCL HIDE NON_GLOBAL");
        }
        if self.sub.hidden_cmds.contains_key(token) {
            bailf!(format!("hidden command named \"{}\" already exists", token) => "TCL HIDE ALREADY_HIDDEN");
        }
        // X4：条目整条摘取走 cmd_take 单咽喉（unlink + tier1 失效 +
        // 世代老化 + 序摘链）。facet 载荷即条目身份（同键恰一条目）。
        let hidden = match self.cmd_take(&key) {
            Some(CmdEntry::Builtin(func)) => HiddenCmd::Builtin {
                func,
                key: key.clone(),
            },
            Some(CmdEntry::Proc(p)) => HiddenCmd::Proc(p),
            Some(CmdEntry::Object(f)) => HiddenCmd::Object(f),
            Some(CmdEntry::Ensemble(d)) => HiddenCmd::Ensemble(d),
            Some(CmdEntry::Alias(_)) => unreachable!("hide 的 found 键探测不含 alias facet"),
            None => unreachable!("found 探测已确认在席"),
        };
        // 全局 proc 的**双键**存储（裸名 + ::-名——`proc unknown` 落
        // "::unknown"，裸键同席）只摘一个时另一键仍可派发/被
        // `namespace which` 看到——同名全部摘除（expose 回原 key）。
        // 统一表序（§5 step-2）：键全死即摘链——隐藏命令不可枚举
        // 的序面同律（oracle：hide = 命令出表；expose = 新表项）。
        for alias in name_variants(name) {
            if self.cmd.entries.remove(&alias).is_some() {
                self.note_delete_command(&alias);
            }
        }
        self.sub.hidden_cmds.insert(token.to_string(), hidden);
        Ok(())
    }

    /// `interp expose`: the hidden command `token` goes back, as `name`.
    pub fn expose_command_truly(&mut self, token: &str, name: &str) -> Fallible<()> {
        if name.contains("::") {
            bailf!("cannot expose to a namespace (use expose to toplevel, then rename)" => "TCL EXPOSE NON_GLOBAL");
        }
        let Some(hidden) = self.sub.hidden_cmds.get(token).cloned() else {
            bailf!(format!("unknown hidden command \"{}\"", token) => &ec::lookup_hiddentoken(&tcl_quote(token)));
        };
        if self.has_command(name) {
            bailf!(format!("exposed command \"{}\" already exists", name) => "TCL EXPOSE COMMAND_EXISTS");
        }
        self.sub.hidden_cmds.remove(token);
        let was = match &hidden {
            HiddenCmd::Builtin { key, .. } => key.clone(),
            _ => token.to_string(),
        };
        let key = name.to_string();
        // X4：条目整条挂表走 cmd_link 单咽喉（占位律 + note_new 序漏
        // 斗 + tier1 失效 + 世代老化——与旧 note_new/tier1/世代序列
        // 同形；占位冲突已被上方 has_command 预检拦截，其文案面更
        // 精确）。
        match hidden {
            HiddenCmd::Builtin { func, .. } => {
                cmd_link_checked(self, &key, CmdEntry::Builtin(func))?;
                // Its arity errors name it as they did.
                if let Some(meta) = self.cmd_meta_get(&was).cloned() {
                    self.cmd_meta_insert(&key, meta);
                }
            }
            HiddenCmd::Proc(p) => cmd_link_checked(self, &key, CmdEntry::Proc(p))?,
            HiddenCmd::Object(f) => {
                // 对象命令键恒 qualified（X5）——expose 回原形。
                cmd_link_checked(self, &key, CmdEntry::Object(f))?;
            }
            HiddenCmd::Ensemble(d) => cmd_link_checked(self, &key, CmdEntry::Ensemble(d))?,
            // X11 余段：Virtual（tcl:*）无实体命令——expose 面 = 名义插
            // 入（cmd 缺席 = 调用即 invalid，安全近似；tclsh 的子命令
            // 实现体安全感知，rtcl 无此架构）。
            HiddenCmd::Virtual => {}
        }
        Ok(())
    }

    /// A command run from outside any script of this interpreter's — an
    /// alias's words, a hidden command — starts a new error: what an
    /// earlier one left here is put aside for the time it runs.
    fn error_start(&mut self) -> (Option<String>, bool, bool) {
        let saved = (
            self.error_state.take_info(),
            self.error_state.take_err_fresh(),
            self.error_state.err_code_raised(),
        );
        self.error_state.set_err_code_raised(false);
        saved
    }

    fn error_restore(&mut self, saved: (Option<String>, bool, bool)) {
        self.error_state.restore_info_fresh_raised(saved);
    }

    /// The end of such a command: an error is its own message, code and
    /// frames.  With no frames, it is its message; and the one append a
    /// raising site suppresses is its own, which was never logged — the
    /// command is logged in the interpreter that asked for it, if at all.
    fn error_end(&mut self, r: &Result<Value>) {
        if let Err(e) = r {
            if self.err_is_error(e) {
                if !self.error_state.err_code_raised() {
                    let code = e.tcl_error_code();
                    let _ = self.global_insert("errorCode".to_string(), Value::from_str(&code));
                }
                if self.error_state.info_is_none() {
                    self.error_state.set_err_info(Some(e.message_text()));
                }
                self.error_state.set_err_fresh(false);
                self.error_state.set_err_while_exec(false);
            }
        }
    }

    /// `::errorCode` / `::errorInfo` of the last error, for the
    /// interpreter that asked for this one to be evaluated.
    fn error_state(&self) -> (Option<Value>, bool, Option<String>, bool) {
        (
            // D1 步骤 1：读经 arena。
            self.global_get("errorCode").cloned(),
            self.error_state.err_code_raised(),
            self.error_state.info_clone(),
            self.error_state.err_fresh(),
        )
    }

    fn take_error_state(&mut self, from: &Interp) {
        let (code, raised, info, fresh) = from.error_state();
        self.take_error(code, raised, info, fresh);
    }

    /// Make an error raised in another interpreter this one's, as
    /// `Tcl_TransferResult` does: its code, its frames.  The command that
    /// reached into the other interpreter then logs as one a script
    /// invoked (tclsh's `ERR_ALREADY_LOGGED`), not as one a file ran.
    fn take_error(&mut self, code: Option<Value>, raised: bool, info: Option<String>, fresh: bool) {
        // -errorcode 在席即视为 raised（teardown 保全的显式错误码——
        // namespace-8.7：源 interp 的 raised 位可能在 trace 求值窗口
        // 被清，但 code 是权威）。
        let raised = raised
            || code
                .as_ref()
                .is_some_and(|v| v.as_str() != "NONE" && !v.as_str().is_empty());
        self.error_state.set_err_code_raised(raised);
        if let Some(v) = code {
            let _ = self.global_insert("errorCode".to_string(), v);
        }
        self.error_state.set_err_info(info);
        self.error_state.set_err_fresh(fresh);
        self.error_state.set_err_while_exec(false);
    }

    /// An alias into another interpreter, gone with its command.
    fn remove_cross_alias(&mut self, name: &str) {
        let key = name_variants(name)
            .into_iter()
            .find(|k| self.sub.cross_aliases.contains_key(k));
        let Some(key) = key else {
            return;
        };
        self.sub.cross_aliases.remove(&key);
        self.cmd.builtin_remove(&key);
        self.cmd_category_remove(&key);
        self.cmd_meta_remove(&key);
        self.note_delete_command(&key);
        self.invalidate(InvalidationReason::TableMutated);
    }

    /// The key the alias `name` is under: the name, or — once it was
    /// renamed — the name it was made under, which still names it.
    fn alias_key(&self, name: &str) -> Option<String> {
        name_variants(name)
            .into_iter()
            .find(|k| self.sub.cross_aliases.contains_key(k) || self.aliases.contains_key(k))
            .or_else(|| self.sub.alias_tokens.get(name).cloned())
    }

    /// The names of the aliases here, each as it was made.
    fn alias_names(&self) -> Value {
        let keys: Vec<&String> = self
            .aliases
            .keys()
            .chain(self.sub.cross_aliases.keys())
            .collect();
        sorted_names(keys.into_iter().map(|key| {
            self.sub
                .alias_tokens
                .iter()
                .find(|(_, current)| current.as_str() == key.as_str())
                .map_or_else(|| key.clone(), |(token, _)| token.clone())
        }))
    }

    /// A command is about to be made under `name`: whatever went by it
    /// goes first (tclsh: creating a command deletes the old one).
    fn replace_command(&mut self, name: &str) {
        if self.has_command(name) {
            let _ = super::proc::cmd_rename(
                self,
                &[
                    Value::from_str("rename"),
                    Value::from_str(name),
                    Value::empty(),
                ],
            );
        }
    }
}

/// `interp invokehidden path cmd ?arg …?` on this interpreter.
/// `ns_ctx` = `-global`（"::"）/-namespace 给的命名空间帧语境（None =
/// 子 interp 现语境原样——oracle 不推帧的缺省形）。
fn invoke_hidden(interp: &mut Interp, args: &[Value], ns_ctx: Option<String>) -> Result<Value> {
    let _saved = interp.error_start();
    // 20.38/20.49（oracle ChildInvokeHidden 的 TclPushStackFrame 律，
    // γ2 批）：命名空间帧语境 = 现命名空间切到目标 + **proc 帧全部
    // 悬挂**——upvar level-1 落到命名空间帧（:: 下 = 全局变量表），
    // 不再链到调用方的局部帧（20.38 的 h1 upvar z → 全局 z）。
    let saved_ns = ns_ctx.as_ref().map(|ns| {
        let ns_sym = if ns == "::" {
            interp.ns_root
        } else {
            interp.ensure_ns_path(ns);
            interp.sym_intern(ns.as_str())
        };
        interp.replace_current_namespace(ns_sym)
    });
    let saved_frames = if ns_ctx.is_some() {
        Some(interp.frames.take_vec())
    } else {
        None
    };
    let r = invoke_hidden_inner(interp, args);
    if let Some(frames) = saved_frames {
        interp.frames.replace_vec(frames);
        interp.sync_frame_stack_depth();
    }
    if let Some(saved) = saved_ns {
        interp.set_current_namespace(saved);
    }
    r
}

/// Invoke hidden command `name` (used by the safe-interpreter default
/// background error handler fallback for a hidden `bgerror`).
pub fn invoke_hidden_name(interp: &mut Interp, name: &str, args: &[Value]) -> Result<Value> {
    let mut full = Vec::with_capacity(args.len());
    full.push(Value::from_str(name));
    if args.len() > 1 {
        full.extend_from_slice(&args[1..]);
    }
    invoke_hidden_inner(interp, &full)
}

/// invokehidden 的分派核（语境已就位）。
fn invoke_hidden_inner(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let name = args[0].as_str();
    // An owned copy: the call below needs the interpreter mutably.
    let Some(hidden) = interp.sub.hidden_cmds.get(name).cloned() else {
        super::list::set_error_code(interp, &ec::lookup_hiddentoken(&tcl_quote(name)));
        return Err(ge(format!("invalid hidden command name \"{}\"", name)));
    };
    // What the call logs for itself if it fails: the words as given.
    let text = args.iter().map(Value::as_str).collect::<Vec<_>>().join(" ");
    let r = match hidden {
        HiddenCmd::Builtin { func, key } => {
            // The shape of a dispatch: a depth level, the arity repair.
            interp.limits.call_depth += 1;
            let result = func(interp, args);
            interp.limits.call_depth -= 1;
            interp.fill_wrong_args(&key, result)
        }
        HiddenCmd::Proc(p) => interp.call_proc(&p, args, name, None),
        HiddenCmd::Object(f) => {
            // 与 Builtin 同分派形（对象命令 = CommandFunc 直调，X5）。
            interp.limits.call_depth += 1;
            let result = f(interp, args);
            interp.limits.call_depth -= 1;
            interp.fill_wrong_args(name, result)
        }
        HiddenCmd::Ensemble(d) => {
            // Back in place for the one call: an ensemble dispatches
            // through the tables. 统一表序（§5 step-2）：临时入表走漏
            // 斗记账、临时出表摘链——瞬态窗口内枚举面不可观测（调度
            // 在内），序表账面保持一致。
            interp.cmd.ensemble_insert(name.to_string(), Rc::clone(&d));
            interp.note_new_command(name);
            interp.invalidate(InvalidationReason::TableMutated);
            let r = interp.dispatch_values(args);
            interp.cmd.ensemble_remove(name);
            interp.note_delete_command(name);
            interp.invalidate(InvalidationReason::TableMutated);
            r
        }
        // X11 余段：Virtual（tcl:*）无实体命令——invokehidden 之 =
        // invalid command（rtcl 无此注册架构；tclsh 侧子命令实现体
        // 安全感知，外部可见面等价）。
        HiddenCmd::Virtual => Err(nf(format!("invalid command name \"{}\"", name))),
    };
    // tclsh logs the hidden command in the child like any command that
    // failed there (an alias's target, by contrast, it does not log).
    if let Err(e) = &r {
        if interp.err_is_error(e) {
            interp.err_harness_frame(&e.message_text(), &text, 1);
        }
    }
    interp.error_end(&r);
    r
}

fn insert_alias_record(
    interp: &mut Interp,
    key: &str,
    record: Option<CrossAlias>,
    words: &[String],
) {
    match record {
        Some(alias) => {
            interp.sub.cross_aliases.insert(key.to_string(), alias);
        }
        None => {
            interp.aliases.insert(
                key.to_string(),
                super::introspect::AliasInfo {
                    target: words[0].clone(),
                    prefix_args: words[1..].to_vec(),
                },
            );
        }
    }
}

/// `rename` of a command that belongs to something rather than to its
/// name (tclsh binds an interpreter's command and an alias's record to the
/// command): those move with it.  An alias whose rename would close a loop
/// of aliases stays where it was, and the error says so.
pub fn rename_bound(
    interp: &mut Interp,
    old_key: &str,
    new_key: &str,
    func: CommandFunc,
) -> Result<()> {
    if std::ptr::fn_addr_eq(func, interp_path_command as CommandFunc) {
        let path = interp.sub.interp_path_names.remove(old_key);
        match (path, new_key.is_empty()) {
            // Renaming the command away deletes the interpreter, as
            // `interp delete` does.
            (Some(path), true) => {
                let names = vec![path.clone()];
                return delete_child(interp, &names, &path).map_err(|f| f.raise(interp));
            }
            (Some(path), false) => {
                interp
                    .sub
                    .interp_path_names
                    .insert(new_key.to_string(), path);
            }
            (None, _) => {}
        }
        return Ok(());
    }
    let (words, mut record): (Vec<String>, Option<CrossAlias>) =
        if std::ptr::fn_addr_eq(func, cross_alias_dispatch as CommandFunc) {
            match interp.sub.cross_aliases.remove(old_key) {
                Some(alias) => {
                    let words = vec![alias.words[0].clone()];
                    (words, Some(alias))
                }
                None => return Ok(()),
            }
        } else if std::ptr::fn_addr_eq(func, super::introspect::alias_dispatch as CommandFunc) {
            match interp.aliases.remove(old_key) {
                Some(info) => {
                    let words = std::iter::once(info.target.clone())
                        .chain(info.prefix_args.iter().cloned())
                        .collect();
                    (words, None)
                }
                None => return Ok(()),
            }
        } else {
            return Ok(());
        };
    let here = interp as *mut Interp;
    // Where the words run: another interpreter for a cross alias, this one
    // for an alias inside it.
    let runs_in = match &record {
        Some(alias) => alias_target(here, alias.up, &alias.down),
        None => Some(here),
    };
    let cut_loose = runs_in.is_none();
    let loops = runs_in.is_some_and(|target| alias_would_loop(here, new_key, target, &words));
    if loops || cut_loose {
        insert_alias_record(interp, old_key, record.take(), &words);
        return Err(alias_loop(new_key).raise(interp));
    }
    // The alias stays findable by the name it was made under.
    let token = interp
        .sub
        .alias_tokens
        .iter()
        .find(|(_, key)| key.as_str() == old_key)
        .map(|(token, _)| token.clone())
        .unwrap_or_else(|| old_key.to_string());
    interp.sub.alias_tokens.remove(&token);
    if new_key.is_empty() {
        interp
            .sub
            .alias_tokens
            .retain(|_, key| key.as_str() != old_key);
        return Ok(());
    }
    insert_alias_record(interp, new_key, record.take(), &words);
    interp.sub.alias_tokens.insert(token, new_key.to_string());
    Ok(())
}

fn alias_loop(name: &str) -> Failure {
    Failure::new(
        format!(
            "cannot define or rename alias \"{}\": would create a loop",
            name
        ),
        "TCL OPERATION INTERP ALIASLOOP",
    )
}

// ── interp limit（oracle tclInterp.c 的 Interp.limit 律，γ2 批）────────

/// epoch 毫秒现值（`clock milliseconds` 同源——时限域的 now）。
pub fn now_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// 回调 owner 是否仍在本树（链顶 self 一侧全活——查活即免解引死
/// Box；oracle TclRemoveScriptLimitCallbacks 的删除清理对偶面）。
fn owner_alive(top: *mut Interp, owner: *mut Interp) -> bool {
    path_down(top, owner).is_some()
}

/// 跑一个 limit 的回调脚本（oracle RunLimitHandlers +
/// CallScriptLimitCallback 律）：脚本在**设置方** interp 的全局语境
/// 求值（TCL_EVAL_GLOBAL）；设置方已亡/已删即跳过；错误走后台异常
/// （bgerror 分发面），不打断本检查。owner 在检查窗内保活
///（Tcl_Preserve 对偶——PreserveGuard）。
pub fn run_limit_handlers(interp: &mut Interp, which: u8) {
    let top = chain_top(interp);
    let handlers = if which == 1 {
        interp.resource_limits.cmd_handlers.clone()
    } else {
        interp.resource_limits.time_handlers.clone()
    };
    for (owner, script) in handlers {
        if !owner_alive(top, owner) {
            continue;
        }
        // SAFETY: owner_alive 证其在活树内（Box 活）；检查期间 interp
        // 持 &mut，树的 Box 无解体窗口。
        let owner_ref = unsafe { &mut *owner };
        let saved = owner_ref.error_start();
        let r = owner_ref.eval(&script);
        owner_ref.error_restore(saved);
        if let Err(e) = r {
            // oracle：code != TCL_OK && !deleted → Tcl_BackgroundException
            //（bgerror handler 分发，缺省 stderr）。事件回调同型入口。
            let msg = e.message_text().to_string();
            let dump = owner_ref
                .error_state
                .take_info()
                .unwrap_or_else(|| msg.clone());
            let options = Value::from_str("-code 1 -level 0");
            super::event::dispatch_background_error(owner_ref, &msg, &dump, options, None);
        }
    }
}

// ── the command ────────────────────────────────────────────────────────

/// What `interp` takes — tclsh's list, in its order.
const INTERP_SUBCOMMANDS: &str = include_str!("data/interp_subcommands.txt");
/// 9.1 的报错词表：已废弃的 `slaves` 仍可分派（前缀 `sl` 亦然）但**不在
/// bad/ambiguous option 清单里出现**（oracle interp-1.2 钉形 2026-12-15）。
const INTERP_SUBCOMMANDS_MSG: &str = include_str!("data/interp_subcommands_msg.txt");
/// What an interpreter's own path command takes.
const PATH_SUBCOMMANDS: &str = include_str!("data/path_subcommands.txt");

/// The index of `word` in `names`, by the tclsh rules: exact, or an
/// unambiguous prefix.
fn table_index(word: &str, names: &[&str], message: &str) -> Fallible<usize> {
    let table: Vec<String> = names.iter().map(|s| s.to_string()).collect();
    super::misc::index_in_table(word, &table, message, false)
        .map_err(|(e, code)| Failure::new(e.message_text(), &code))
}

/// `interp` 子词索引：分派含已废弃 `slaves`，错误词表用 9.1 形
/// （无 slaves——oracle `interp frobox`/`interp s` 钉形）。失败时按
/// 展示表重排错误文本（bad/ambiguous 两形同律）。
fn interp_sub_index(word: &str) -> Fallible<usize> {
    match table_index(word, &data_words(INTERP_SUBCOMMANDS), "option") {
        Ok(index) => Ok(index),
        Err(_) => table_index(word, &data_words(INTERP_SUBCOMMANDS_MSG), "option"),
    }
}

fn sorted_names(names: impl Iterator<Item = String>) -> Value {
    let mut names: Vec<String> = names.collect();
    names.sort();
    names.dedup();
    Value::from_list_cached(names.iter().map(|n| Value::from_str(n)).collect())
}

/// `interp cmd ?arg …?`
pub fn cmd_interp(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let Some(sub) = args.get(1) else {
        return Err(wa(
            "interp",
            1,
            args,
            crate::interp::registry::usage("interp"),
        ));
    };
    let index = raise(interp, interp_sub_index(sub.as_str()))?;
    let subs = data_words(INTERP_SUBCOMMANDS);
    match subs[index] {
        "create" => return interp_create(interp, &args[2..]),
        "delete" => {
            for path in &args[2..] {
                let names = raise(interp, path_names(path.as_str()))?;
                if names.is_empty() {
                    bail!(interp => "cannot delete the current interpreter", "TCL OPERATION INTERP DELETESELF");
                }
                delete_child(interp, &names, path.as_str()).map_err(|f| f.raise(interp))?;
            }
            return Ok(Value::empty());
        }
        "exists" => {
            need!(max args, 3, 2, "interp exists", "?path?");
            let found = args.get(2).is_none_or(|p| interp.find(p.as_str()).is_ok());
            return Ok(Value::from_int(found as i64));
        }
        "slaves" | "children" => {
            check!(args.len() > 3 => wa(format!("interp {}", subs[index]), 2, args, "?path?"));
            return on_interp(interp, args.get(2), |i| {
                sorted_names(i.sub.child_interps.keys().cloned())
            });
        }
        "eval" => {
            need!(min args, 4, 4, "interp eval", "path arg ?arg ...?");
            let (prov, script_cl, script) = if args.len() == 4 {
                let (word_idx, total) = if interp.cur_cmd_word_srcs.len() == 3 {
                    (2usize, 3usize)
                } else {
                    (3usize, args.len())
                };
                let prov = interp.resolve_script_provenance(word_idx, &args[3], total);
                (prov, args[3].cl_locs(), args[3].as_str().to_string())
            } else {
                (
                    (CmdFrameKind::Eval, None, 1),
                    None,
                    args[3..]
                        .iter()
                        .map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" "),
                )
            };
            let max_steps = interp.limits.max_steps;
            return run_eval(interp, args[2].as_str(), |child| {
                child.limits.max_steps = max_steps;
                let r = child.eval_site_script_prov(
                    super::super::eval_site::EvalSite::InterpEval,
                    &script,
                    script_cl,
                    prov.0,
                    prov.1,
                    prov.2,
                );
                // interp-26.9（γ2 批 2026-12-15）：体错误出口帧
                // `("interp eval" body line N)`——**仅当体内最内层失败
                // 命令的行 > 1**（oracle 实测钉形 2026-12-15：行 1 的
                // 单命令面无帧——EvalObjv fast path / 首命令体帧豁免；
                // 行 ≥ 2 带 N = 失败命令的体相对行——ec/f4/26.9 形）。
                if let Err(e) = &r {
                    let line = child.error_state.err_line();
                    if child.err_is_error(e) && line > 1 {
                        child.err_exit_frame_at("\"interp eval\" body", line);
                    }
                }
                // interp limit：eval 边界 post-check（oracle ChildEval 的
                // 单命令 fast path 走 EvalObjv post-check 律——34.14 形）。
                if r.is_ok() && child.resource_limits.active != 0 && child.resource_limits_ready() {
                    child.resource_limit_check()?;
                }
                r
            });
        }
        "issafe" => {
            need!(max args, 3, 2, "interp issafe", "?path?");
            return on_interp(interp, args.get(2), |i| {
                Value::from_int(i.sub.is_safe as i64)
            });
        }
        "recursionlimit" => {
            if !(3..=4).contains(&args.len()) {
                return Err(wa("interp recursionlimit", 2, args, "path ?newlimit?"));
            }
            find_checked(interp, args[2].as_str())?;
            if args.len() == 4 && interp.sub.is_safe {
                bail!(interp => "permission denied: safe interpreters cannot change recursion limit", "TCL OPERATION INTERP UNSAFE");
            }
            let limit = match args.get(3) {
                None => None,
                Some(v) => {
                    let Some(n) = v.as_int() else {
                        if v.is_out_of_wide_integer() {
                            bail!(interp => "integer value too large to represent", "ARITH IOVERFLOW {integer value too large to represent}");
                        }
                        bail!(interp => format!("expected integer but got \"{}\"", v.as_str()), "TCL VALUE NUMBER");
                    };
                    if n <= 0 {
                        bail!(interp => "recursion limit must be > 0", "TCL OPERATION INTERP BADLIMIT");
                    }
                    Some(n as usize)
                }
            };
            let self_ptr: *const Interp = interp;
            return run(interp, args[2].as_str(), |child| {
                if let Some(limit) = limit {
                    child.set_max_call_depth(limit);
                    // tclInterp.c: setting the limit on the *current*
                    // interpreter while already deeper fails immediately.
                    if std::ptr::eq(child as *const Interp, self_ptr)
                        && child.num_levels > child.limits.max_call_depth
                    {
                        bailf!("falling back due to new recursion limit" => "TCL RECURSION");
                    }
                }
                Ok(Value::from_int(child.limits.max_call_depth as i64))
            });
        }
        "marktrusted" => {
            need!(args, 3, 2, "interp marktrusted", "path");
            find_checked(interp, args[2].as_str())?;
            if interp.sub.is_safe {
                bail!(interp => "permission denied: safe interpreter cannot mark trusted", "TCL OPERATION INTERP UNSAFE");
            }
            return run(interp, args[2].as_str(), |child| {
                child.sub.is_safe = false;
                Ok(Value::empty())
            });
        }
        "hide" | "expose" => {
            let hide = subs[index] == "hide";
            let (usage, verb) = if hide {
                ("path cmdName ?hiddenCmdName?", "hide")
            } else {
                ("path hiddenCmdName ?cmdName?", "expose")
            };
            check!(!(4..=5).contains(&args.len()) => wa(format!("interp {}", subs[index]), 2, args, usage));
            find_checked(interp, args[2].as_str())?;
            if interp.sub.is_safe {
                bail!(interp => format!("permission denied: safe interpreter cannot {verb} commands"), "TCL OPERATION INTERP UNSAFE");
            }
            let first = args[3].clone();
            let second = args.get(4).cloned().unwrap_or_else(|| args[3].clone());
            return run(interp, args[2].as_str(), |child| {
                if hide {
                    child.hide_command_truly(first.as_str(), second.as_str())?;
                } else {
                    child.expose_command_truly(first.as_str(), second.as_str())?;
                }
                Ok(Value::empty())
            });
        }
        "hidden" => {
            need!(max args, 3, 2, "interp hidden", "?path?");
            return on_interp(interp, args.get(2), |i| {
                sorted_names(i.sub.hidden_cmds.keys().cloned())
            });
        }
        "invokehidden" => {
            // `path ?-namespace ns? ?-global? ?--? cmd ?arg ..?`: the
            // options follow the path, and name the namespace the hidden
            // command runs in（oracle ChildInvokeHidden 的
            // TclPushStackFrame 律——γ2 批 20.38/20.49）。
            let mut i = 3;
            let mut ns_ctx: Option<String> = None;
            while i < args.len() && args[i].as_str().starts_with('-') {
                let opt = raise(
                    interp,
                    table_index(args[i].as_str(), &["-global", "-namespace", "--"], "option"),
                )?;
                match opt {
                    0 => ns_ctx = Some("::".to_string()),
                    1 => {
                        i += 1;
                        ns_ctx = args.get(i).map(|v| v.as_str().to_string());
                    }
                    _ => {
                        i += 1;
                        break;
                    }
                }
                i += 1;
            }
            check!(args.len() < i + 1 => wa("interp invokehidden", 2, args, "path ?-namespace ns? ?-global? ?--? cmd ?arg ..?"));
            find_checked(interp, args[2].as_str())?;
            if interp.sub.is_safe {
                bail!(interp => "not allowed to invoke hidden commands from safe interpreter", "TCL OPERATION INTERP UNSAFE");
            }
            let call: Vec<Value> = args[i..].to_vec();
            return run_eval_raw_return(interp, args[2].as_str(), |child| {
                invoke_hidden(child, &call, ns_ctx)
            });
        }
        "aliases" => {
            need!(max args, 3, 2, "interp aliases", "?path?");
            return on_interp(interp, args.get(2), Interp::alias_names);
        }
        // Tcl 9.1 `interp set path varName ?value?`：目标解释器的全局
        // 变量读写（path 空 = 当前变量帧，apply/catch 内可见）；
        // trace/const 语义由变量层自然承载（读写在 set/get 咽喉）。
        "set" => {
            if !(4..=5).contains(&args.len()) {
                return Err(wa("interp set", 3, args, "path varName ?value?"));
            }
            let (path, name) = (args[2].as_str(), args[3].as_str().to_string());
            let value = args.get(4).cloned();
            if path.is_empty() {
                if let Some(v) = value {
                    interp.set_var(&name, v)?;
                }
                return interp.read_var(&name);
            }
            find_checked(interp, path)?;
            return run(interp, path, move |child| {
                let saved_ns = child.current_namespace;
                child.set_current_namespace(child.ns_root);
                let out = match value {
                    Some(v) => child.set_var(&name, v).and_then(|_| child.read_var(&name)),
                    None => child.read_var(&name),
                }
                .map_err(|e| child_read_failure(child, &e));
                child.set_current_namespace(saved_ns);
                out
            });
        }
        "target" => {
            need!(args, 4, 2, "interp target", "path alias");
            let path = args[2].as_str();
            let name = args[3].as_str().to_string();
            find_checked(interp, path)?;
            let found = run(interp, path, |child| {
                Ok(child.hop(&name).and_then(|hop| match hop {
                    // An alias inside the interpreter runs there.
                    Hop::Here(_) => Some(child as *mut Interp),
                    Hop::There(alias) => alias_target(child as *mut Interp, alias.up, &alias.down),
                }))
            })?;
            let Some(target) = found else {
                bail!(interp => format!("alias \"{}\" in path \"{}\" not found", name, path), &ec::lookup_alias(&tcl_quote(&name)));
            };
            return match path_down(interp as *mut Interp, target) {
                Some(names) => Ok(Value::from_list_cached(
                    names.iter().map(|n| Value::from_str(n)).collect(),
                )),
                None => Err(fail!(interp => format!(
                        "target interpreter for alias \"{}\" in path \"{}\" is not my descendant",
                        name, path
                    ), "TCL OPERATION INTERP TARGETSHROUDED")),
            };
        }
        "alias" => return interp_alias(interp, args),
        "debug" => {
            // TIP #3xx 单向开关（oracle ChildDebugCmd 律 2026-12-15）：
            // `-frame <bool>` 解析布尔后**置位只认真值**（0 静默忽略——
            // 帧调试开启即不可关），结果 = 当前开关值；`-frame` 单独 =
            // 查询；无选项 = {-frame <0|1>}。38.1/38.2。
            if !(3..=5).contains(&args.len()) {
                return Err(wa("interp debug", 2, args, "path ?-frame ?bool??"));
            }
            find_checked(interp, args[2].as_str())?;
            if let Some(option) = args.get(3) {
                raise(
                    interp,
                    table_index(option.as_str(), &["-frame"], "debug option"),
                )?;
                let flag = args
                    .get(4)
                    .map(crate::types::expr_funcs::strict_bool)
                    .transpose()?;
                return run(interp, args[2].as_str(), move |child| {
                    if flag == Some(true) {
                        child.debug_frame = true;
                    }
                    Ok(Value::from_int(child.debug_frame as i64))
                });
            }
            return run(interp, args[2].as_str(), |child| {
                Ok(Value::from_list_cached(vec![
                    Value::from_str("-frame"),
                    Value::from_int(child.debug_frame as i64),
                ]))
            });
        }
        // tclsh keeps one background-error handler per interpreter.
        // X13/timer-8.2（oracle tbg/tbg2 钉形 2026-12-08）：GET = 在席
        // 前缀原文（缺省 ::tcl::Bgerror）；SET = cmdPrefix 须为 ≥1 元素
        // 列表（空 = "cmdPrefix must be list of length >= 1"），不存在
        // 命令不校验、原文存储原文回。
        "bgerror" => {
            if !(3..=4).contains(&args.len()) {
                return Err(wa("interp bgerror", 2, args, "path ?cmdPrefix?"));
            }
            let path = args[2].as_str();
            find_checked(interp, path)?;
            if args.len() == 3 {
                return run(interp, path, |child| {
                    Ok(Value::from_str(
                        child.bgerror_handler.as_deref().unwrap_or("::tcl::Bgerror"),
                    ))
                });
            }
            let prefix = args[3].as_str().to_string();
            check!(strict_list(interp, &args[3]).map_or(true, |e| e.is_empty()) => ge("cmdPrefix must be list of length >= 1"));
            return run(interp, path, move |child| {
                child.bgerror_handler = Some(prefix.clone());
                Ok(Value::from_str(&prefix))
            });
        }
        // tclInterp.c OPT_SHARE/OPT_TRANSFER（1470-1504）：src interp 取
        // 通道（**src 表解析**）、注册进 dst 表（Tcl_RegisterChannel——
        // 本体引用 +1）、transfer 再从 src 表摘除（Tcl_UnregisterChannel
        // ——引用 -1，末引用析构）。校验序 = src → chan → dst（oracle
        // 错误序钉形 2026-12-09：bad src+chan 报 interp、bad chan+dst 报
        // channel）。安全面：share/transfer 不在安全隐藏清单——safe
        // interp 对自己的子树同样可用（oracle 实测）。
        "share" | "transfer" => {
            let transfer = subs[index] == "transfer";
            check!(args.len() != 5 => wa(format!("interp {}", subs[index]), 2, args, "srcPath channel destPath"));
            let src = find_checked(interp, args[2].as_str())?;
            let chan_name = args[3].as_str().to_string();
            let Some(rc) = (unsafe { &*src }).channels.share_clone(&chan_name) else {
                return Err(super::chan_not_found(interp, &chan_name));
            };
            let dst = find_checked(interp, args[4].as_str())?;
            // SAFETY: see the pointer discipline note.
            unsafe {
                (*dst).channels.admit(chan_name.clone(), rc);
                if transfer {
                    (*src).channels.detach(&chan_name);
                }
            }
            Ok(Value::empty())
        }
        "limit" => {
            // `interp limit path limitType ?-option value ...?`（oracle
            // ChildCommandLimitCmd/ChildTimeLimitCmd 逐函数对齐，γ2 批
            // 2026-12-15）。`head` = 报 wrong-args 用的调用词
            //（words[0..consumed]）。
            check!(args.len() < 4 => wa("interp limit", 2, args, "path limitType ?-option value ...?"));
            let head: Vec<String> = args[..3].iter().map(|v| v.as_str().to_string()).collect();
            return limit_cmd(interp, args[2].as_str(), &head, &args[3..]);
        }
        other => {
            return Err(ge(format!("interp {}: not supported by rtcl", other)));
        }
    }
}

/// `interp limit`（或 path 命令形 `$i limit`）的实现核。`head` 是
/// limitType 之前的调用词（`interp limit path` / `[cmdword, "limit"]`），
/// `rest` 自 limitType 起。
fn parse_limit_opt(interp: &mut Interp, v: &Value, err: &str) -> Result<Option<Option<u64>>> {
    if v.as_str().is_empty() {
        return Ok(Some(None));
    }
    let n = parse_count(v).map_err(|f| f.raise(interp))?;
    if n < 0 {
        return Err(Failure::new(err, "TCL OPERATION INTERP BADVALUE").raise(interp));
    }
    Ok(Some(Some(n as u64)))
}

fn set_limit_active(rl: &mut crate::interp::components::InterpResourceLimits, bit: u8, on: bool) {
    rl.active = if on {
        rl.active | bit
    } else {
        rl.active & !bit
    };
    rl.exceeded &= !bit;
}

fn limit_cmd(interp: &mut Interp, path: &str, head: &[String], rest: &[Value]) -> Result<Value> {
    let Some(type_word) = rest.first() else {
        // `$i limit`（path 形裸调）——oracle：`wrong # args: should be
        // "$i limit limitType ?-option value ...?"`。
        let name = format!("{} limit", head.join(" "));
        return Err(Error::wrong_args_with_usage(
            &name,
            head.len() + 1,
            head.len() + 2,
            "limitType ?-option value ...?",
        ));
    };
    let is_commands = raise(
        interp,
        table_index(type_word.as_str(), &["commands", "time"], "limit type"),
    )? == 0;
    // 目标解析；**当前 interp 自身**（`{}` 或 path 命令形自指）自限
    // 不可触（oracle："limits on current interpreter inaccessible"，
    // EC TCL OPERATION INTERP SELF——interp == childInterp 指针对）。
    let target = find_checked(interp, path)?;
    if std::ptr::eq(target, interp as *const Interp as *mut Interp) {
        bail!(interp => "limits on current interpreter inaccessible", "TCL OPERATION INTERP SELF");
    }
    // wrong-args 呈现词 = head + limitType。
    let mut call_words: Vec<String> = head.to_vec();
    call_words.push(type_word.as_str().to_string());
    let call = call_words.join(" ");
    let opts: &[&str] = if is_commands {
        &["-command", "-granularity", "-value"]
    } else {
        &["-command", "-granularity", "-milliseconds", "-seconds"]
    };
    let rest = &rest[1..];
    // 查询面：无选项 = 全量 dict；单选项 = 该项现值（未设 = 空串）。
    if rest.is_empty() {
        return run(interp, path, |child| {
            let rl = &child.resource_limits;
            let mut dict = vec![
                Value::from_str("-command"),
                limit_script_value(rl, is_commands),
                Value::from_str("-granularity"),
                Value::from_int(limit_granularity(rl, is_commands)),
            ];
            if is_commands {
                dict.push(Value::from_str("-value"));
                dict.push(limit_cmd_value(rl));
            } else {
                dict.push(Value::from_str("-milliseconds"));
                dict.push(limit_time_value(rl, true));
                dict.push(Value::from_str("-seconds"));
                dict.push(limit_time_value(rl, false));
            }
            Ok(Value::from_list_cached(dict))
        });
    }
    if rest.len() == 1 {
        let word = rest[0].as_str().to_string();
        return run(interp, path, move |child| {
            let rl = &child.resource_limits;
            match table_index(&word, opts, "option") {
                Ok(0) => Ok(limit_script_value(rl, is_commands)),
                Ok(1) => Ok(Value::from_int(limit_granularity(rl, is_commands))),
                Ok(i) => Ok(if is_commands {
                    limit_cmd_value(rl)
                } else {
                    limit_time_value(rl, i == 2)
                }),
                Err(failure) => Err(failure),
            }
        });
    }
    if rest.len() % 2 == 1 {
        // 奇数选项对：wrong-args 以调用词呈现（oracle Tcl_WrongNumArgs
        // 于 consumedObjc——`interp limit path type ?-option value ...?`）。
        return Err(Error::wrong_args_with_usage(
            &call,
            call_words.len(),
            call_words.len() + rest.len(),
            "?-option value ...?",
        ));
    }
    // 设置面：先全验后应用（script → granularity → value/time 顺）。
    let mut script: Option<String> = None;
    let mut gran: Option<u64> = None;
    let mut value: Option<Option<u64>> = None;
    let mut milli: Option<Option<u64>> = None;
    let mut sec: Option<Option<u64>> = None;
    let mut i = 0;
    while i < rest.len() {
        let v = &rest[i + 1];
        match (
            is_commands,
            raise(interp, table_index(rest[i].as_str(), opts, "option"))?,
        ) {
            (_, 0) => script = Some(v.as_str().to_string()),
            (_, 1) => {
                let n = parse_count(v).map_err(|f| f.raise(interp))?;
                if n < 1 {
                    bail!(interp => "granularity must be at least 1", "TCL OPERATION INTERP BADVALUE");
                }
                gran = Some(n as u64);
            }
            (true, 2) => {
                value = parse_limit_opt(interp, v, "command limit value must be at least 0")?
            }
            (false, 3) => sec = parse_limit_opt(interp, v, "seconds must be non-negative")?,
            (false, 2) => {
                milli = parse_limit_opt(interp, v, "milliseconds must be non-negative")?;
            }
            _ => unreachable!("option table matches"),
        }
        i += 2;
    }
    // 时限复位互斥（oracle："may only set/reset -milliseconds if
    // -seconds is (not) also being reset"）。
    let sec_set = sec.is_some_and(|v| v.is_some());
    let milli_on = milli.is_some_and(|v| v.is_some());
    if !is_commands {
        // oracle ChildTimeLimitCmd 的复位互斥（secLen/milliLen 串长判）：
        // 清 -seconds 同时**设置** -milliseconds = 错；清 -milliseconds
        // 而 -seconds 未给或**在设** = 错；双清 = 合法复位。
        let sec_reset = sec == Some(None);
        let milli_reset = milli == Some(None);
        if sec_reset && milli_on {
            bail!(interp => "may only set -milliseconds if -seconds is not also being reset", "TCL OPERATION INTERP BADUSAGE");
        }
        if milli_reset && (sec.is_none() || sec_set) {
            bail!(interp => "may only reset -milliseconds if -seconds is also being reset", "TCL OPERATION INTERP BADUSAGE");
        }
    }
    let owner = interp as *const Interp as *mut Interp;
    run(interp, path, move |child| {
        let rl = &mut child.resource_limits;
        if is_commands {
            if let Some(v) = value {
                rl.cmd_value = v;
                set_limit_active(rl, 1, v.is_some());
            }
        } else if milli.is_some() || sec.is_some() {
            let mut moment = rl.time_moment_ms;
            if let Some(Some(s)) = sec {
                moment = (moment % 1000) + s * 1000;
            }
            if let Some(Some(m)) = milli {
                moment = (moment / 1000) * 1000 + m;
            }
            rl.time_moment_ms = moment;
            set_limit_active(rl, 2, milli_on || sec_set);
        }
        if let Some(s) = script {
            let handlers = if is_commands {
                &mut rl.cmd_handlers
            } else {
                &mut rl.time_handlers
            };
            if s.is_empty() {
                handlers.clear();
            } else {
                handlers.retain(|(o, _)| !std::ptr::eq(*o, owner));
                handlers.push((owner, s));
            }
        }
        if let Some(g) = gran {
            if is_commands {
                rl.cmd_granularity = g;
            } else {
                rl.time_granularity = g;
            }
        }
        Ok(Value::empty())
    })
}

/// Current `-command` handler script value for a limit kind.
fn limit_script_value(
    rl: &crate::interp::components::InterpResourceLimits,
    is_commands: bool,
) -> Value {
    which_handlers(rl, is_commands)
        .last()
        .map_or_else(Value::empty, |(_, s)| Value::from_str(s))
}

fn limit_granularity(
    rl: &crate::interp::components::InterpResourceLimits,
    is_commands: bool,
) -> i64 {
    (if is_commands {
        rl.cmd_granularity
    } else {
        rl.time_granularity
    }) as i64
}

fn limit_cmd_value(rl: &crate::interp::components::InterpResourceLimits) -> Value {
    if rl.active & 1 == 0 {
        Value::empty()
    } else {
        rl.cmd_value
            .map_or_else(Value::empty, |v| Value::from_int(v as i64))
    }
}

fn limit_time_value(rl: &crate::interp::components::InterpResourceLimits, ms: bool) -> Value {
    if rl.active & 2 == 0 {
        return Value::empty();
    }
    let moment = rl.time_moment_ms;
    let v = if ms { moment % 1000 } else { moment / 1000 };
    Value::from_int(v as i64)
}

/// 命令/时限各自的回调表取用。
fn which_handlers(
    rl: &crate::interp::components::InterpResourceLimits,
    is_commands: bool,
) -> &[(*mut Interp, String)] {
    if is_commands {
        &rl.cmd_handlers
    } else {
        &rl.time_handlers
    }
}

/// 非负整数解析（oracle TclGetIntFromObj/TclGetWideIntFromObj 错误形
/// `expected integer but got "foobar"`；粒度/value/秒/毫秒共用）。
fn parse_count(v: &Value) -> std::result::Result<i64, Failure> {
    match crate::types::bignum::parse_int(v.as_str()) {
        Some(crate::types::bignum::IntRep::I64(n)) => Ok(n),
        Some(crate::types::bignum::IntRep::Big(_)) => Ok(i64::MAX),
        None => Err(Failure::new(
            format!("expected integer but got \"{}\"", v.as_str()),
            "TCL VALUE INTEGER",
        )),
    }
}

/// `interp create ?-safe? ?--? ?path?`
fn interp_create(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // "Weird historical rules: "-safe" is accepted at the end, too."
    let mut safe = false;
    let mut last = false;
    let mut given: Option<&Value> = None;
    for a in args {
        if !last && a.as_str().starts_with('-') {
            let opt =
                table_index(a.as_str(), &["-safe", "--"], "option").map_err(|f| f.raise(interp))?;
            if opt == 0 {
                safe = true;
            } else {
                last = true;
            }
            continue;
        }
        check!(given.is_some() => wa("interp create", 2, args, "?-safe? ?--? ?path?"));
        given = Some(a);
    }
    // tclsh: `interp0`, `interp1`, … — the counter is **monotonic**
    // (X11/N7.1：`interp delete` 释放的名不复用——tclInterp.c 的计数
    // 器只升不降；oracle create→delete→create = interp0、interp1)。
    // 候选名被占时越号继续找（同名冲突保护），空闲即取并推进计数。
    let default_name = |interp: &Interp| {
        let mut i = interp.sub.interp_name_counter.get();
        loop {
            let candidate = format!("interp{i}");
            if !interp.has_command(&candidate) {
                interp.sub.interp_name_counter.set(i + 1);
                return candidate;
            }
            i += 1;
        }
    };
    let mut holder = interp as *mut Interp;
    let given_path = given.map(|v| v.as_str().to_string()).unwrap_or_default();
    let names = given
        .map(|_| raise(interp, path_names(&given_path)))
        .transpose()?
        .unwrap_or_default();
    // One name is the whole word, whatever it contains; more names put the
    // interpreter in the one the earlier names lead to.
    let name = if names.len() < 2 {
        if given.is_none() {
            default_name(interp)
        } else {
            given_path.clone()
        }
    } else {
        for n in &names[..names.len() - 1] {
            match child_of(holder, n) {
                Some(next) => holder = next,
                None => return Err(no_interp(&given_path).raise(interp)),
            }
        }
        names.last().expect("at least two names").clone()
    };
    // SAFETY: see the pointer discipline note.
    let (already, parent_safe) = unsafe {
        (
            (*holder).sub.child_interps.contains_key(&name),
            (*holder).sub.is_safe,
        )
    };
    check!(already => ge(format!(
        "interpreter named \"{}\" already exists, cannot create",
        name
    )));
    let safe = safe || parent_safe;

    // SAFETY: `holder` follows the pointer discipline note.
    let mut child = Box::new(unsafe { Interp::fork_child(&*holder) });
    // Tcl 9.1 `Tcl_CreateInterp` (ARCH-TODO N7.2): child interpreters do NOT
    // inherit CLI globals (`argc`, `argv`, `argv0`, `tcl_rcFileName`) — those
    // are seeded only by `Tcl_Main` on the primary CLI interpreter.
    for cli_var in ["argc", "argv", "argv0", "tcl_rcFileName"] {
        child.global_remove(cli_var);
    }
    // Tcl_CreateInterp + Tcl_Init for an unsafe child (tclInterp.c:2836):
    // LocatePreInitScript checks `env(TCL_LIBRARY)` before the embedded
    // library and sources `$TCL_LIBRARY/init.tcl` (init-0.2). Our
    // Interp::new already ran the vendored init.tcl; when TCL_LIBRARY
    // names a directory containing init.tcl, run that pre-init script too
    // and record it as tcl_library (the C lookup sets tcl_library to the
    // chosen directory).
    #[cfg(all(feature = "env", feature = "file"))]
    if !safe {
        if let Ok(dir) = std::env::var("TCL_LIBRARY") {
            if !dir.is_empty() {
                let path = format!(
                    "{}{}init.tcl",
                    dir,
                    if dir.ends_with('/') { "" } else { "/" }
                );
                // SAFETY: `holder` follows the pointer discipline note.
                let script = unsafe { (*holder).host.host_fs.read_file(&path) };
                if let Ok(script) = script {
                    child.global_insert("tcl_library".to_string(), Value::from_str(&dir));
                    child.eval(&script)?;
                }
            }
        }
    }
    if safe {
        make_safe(&mut child);
    }

    let canonical_name = name
        .contains("::")
        .then(|| super::namespace::normalise(&name));
    // SAFETY: see the pointer discipline note.
    unsafe {
        let holder = &mut *holder;
        if let Some(canonical) = &canonical_name {
            let cut = canonical.rfind("::").expect("checked above");
            let ns = if cut == 0 { "::" } else { &canonical[..cut] };
            holder.ensure_ns_path(ns);
        }
        // N1（safe-7.3 钉形 2026-12-14，tclInterp.c slavePtr->masterPtr）：
        // owner = **直接持有者**（holder——路径末段之前的 interp），不是
        // 发令 interp——孙 interp 的 owner 曾被设成顶层，别名 up 链
        // （alias_target 的 owner_of 走链）在孙层断链 → invalid command。
        child.sub.owner = holder as *mut Interp;
        // Interpreter command registration: canonicalise runs of colons
        // (`::::j` -> `::j`; Tcl treats the leading separator run as the
        // global-qualified path), while the child-table key and reported
        // result keep the name as written.
        let cmd_name = canonical_name.unwrap_or_else(|| name.clone());
        holder.sub.child_interps.insert(name.clone(), Some(child));
        // The command of its own name replaces whatever went by it.
        if holder.sub.interp_path_names.get(&cmd_name).is_none() {
            holder.replace_command(&cmd_name);
        }
        holder
            .sub
            .interp_path_names
            .insert(cmd_name.clone(), name.clone());
        if holder
            .cmd
            .builtin_insert(cmd_name.clone(), interp_path_command)
            .is_none()
        {
            holder.note_new_command(&cmd_name);
        }
        holder.invalidate(InvalidationReason::TableMutated);
    }
    // tclsh answers the path as it was written.
    Ok(Value::from_str(if given.is_some() {
        &given_path
    } else {
        &name
    }))
}

fn path_arity(sub: &str) -> (usize, usize, &'static str, usize) {
    for line in include_str!("data/path_subcommand_arity.txt").lines() {
        let mut p = line.split('\t');
        if p.next() != Some(sub) {
            continue;
        }
        let min = p.next().and_then(|v| v.parse().ok()).unwrap_or(0);
        let max = match p.next() {
            Some("*") | None => usize::MAX,
            Some(v) => v.parse().unwrap_or(usize::MAX),
        };
        let expected = p.next().and_then(|v| v.parse().ok()).unwrap_or(2);
        let usage = p.next().unwrap_or("");
        return (min, max, usage, expected);
    }
    (0, usize::MAX, "", 2)
}

/// The command of an interpreter's path: the path is the invoked word.
fn interp_path_command(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let word = args[0].as_str().to_string();
    // 命名空间内短名拼写（N2/msgcat 0.x，2026-12-14）：`interp create
    // ::ns::path` 的命令注册键 = 全路径（child_interps 键域），命名空间
    // 内以短名调用时 tclsh 的命令绑定即子 interp 本体——rtcl 以
    // （当前 ns :: 词）补映射查找；词自带 `::`（全路径拼写）直查同形。
    // 命名空间内拼写先试（ns 遮蔽全局——oracle 命令解析序）：相对多段
    // 路径（`s2::g1`——中间段是 ns）与短名同律；绝对词（`::` 开头）
    // lookup 的 `::word` 臂已覆，再拼必 miss。
    let path: String = {
        let cur = current_ns(interp);
        let qualified =
            (cur != "::" && !word.starts_with("::")).then(|| format!("{}::{}", cur, word));
        qualified
            .and_then(|q| lookup(&interp.sub.interp_path_names, &q).cloned())
            .or_else(|| lookup(&interp.sub.interp_path_names, &word).cloned())
            .unwrap_or_else(|| word.clone())
    };
    let Some(sub) = args.get(1) else {
        return Err(wa(&word, 1, args, crate::interp::usage::U_CMD_ARG));
    };
    let path_subs = data_words(PATH_SUBCOMMANDS);
    let index = raise(interp, table_index(sub.as_str(), &path_subs, "option"))?;
    // tclsh words the path command's arity errors its own way.
    let (min, max, usage, expected) = path_arity(path_subs[index]);
    if args.len() < min || args.len() > max {
        return Err(wa(
            &format!("{word} {}", path_subs[index]),
            expected,
            args,
            usage,
        ));
    }
    let rest = &args[2..];
    if path_subs[index] == "alias" {
        let usage = "aliasName ?targetName? ?arg ...?";
        let Some(first) = rest.first() else {
            return Err(wa(&format!("{word} alias"), 2, args, usage));
        };
        let name = first.as_str().to_string();
        return match rest.get(1) {
            None => alias_describe(interp, &path, &name),
            // `$path alias name {}`; with more words than that it is
            // neither a deletion nor an alias.
            Some(target) if target.as_str().is_empty() => {
                if rest.len() == 2 {
                    alias_delete(interp, &path, &name)
                } else {
                    Err(wa(&format!("{word} alias"), 2, args, usage))
                }
            }
            // `$path alias name target ?arg …?`: alias in `$path` targeting
            // the interpreter running the path command (`up = s_names.len()`,
            // NOT `0` — passing `&[]` previously made `alias_target` loop back
            // into `$path` itself, overflowing the stack on `nre-X.1` & `interp-16.0`).
            Some(_) => {
                let s_names = match path_names(&path) {
                    Ok(n) => n,
                    Err(failure) => return Err(failure.raise(interp)),
                };
                let here = interp as *mut Interp;
                alias_create(interp, &path, &s_names, &name, here, &[], &rest[1..])
            }
        };
    }
    let mut call: Vec<Value> = Vec::with_capacity(args.len() + 1);
    call.push(Value::from_str("interp"));
    call.push(Value::from_str(path_subs[index]));
    call.push(Value::from_str(&path));
    call.extend_from_slice(rest);
    cmd_interp(interp, &call)
}

/// `interp alias path name` — the words the alias runs, or `{}`.
fn alias_describe(interp: &mut Interp, path: &str, name: &str) -> Result<Value> {
    run(interp, path, |child| {
        let Some(key) = child.alias_key(name) else {
            return Ok(Value::empty());
        };
        let words: Vec<String> = match child.hop(&key) {
            Some(Hop::Here(words)) => words,
            Some(Hop::There(alias)) => alias.words,
            None => return Ok(Value::empty()),
        };
        Ok(Value::from_list_cached(
            words.iter().map(|w| Value::from_str(w)).collect(),
        ))
    })
}

/// `interp alias path name {}`
fn alias_delete(interp: &mut Interp, path: &str, name: &str) -> Result<Value> {
    run(interp, path, |child| {
        let Some(key) = child.alias_key(name) else {
            bailf!(format!("alias \"{}\" not found", name) => &ec::lookup_alias(&tcl_quote(name)));
        };
        child.sub.cross_aliases.remove(&key);
        child.aliases.remove(&key);
        child.cmd.builtin_remove(&key);
        child.cmd_category_remove(&key);
        child.cmd_meta_remove(&key);
        // 23.1/23.2（oracle DeleteCommand 律，γ2 批）：删命令连带清
        // **隐藏表**同名条目（`a hide bar` 后 `a alias bar {}`——hidden
        // 残留即 23.1 的失败形）。
        child.sub.hidden_cmds.remove(&key);
        child.note_delete_command(&key);
        child
            .sub
            .alias_tokens
            .retain(|_, current| current.as_str() != key.as_str());
        child.invalidate(InvalidationReason::Tier1LeafRenamed { key: &key });
        child.invalidate(InvalidationReason::TableMutated);
        Ok(Value::empty())
    })
}

/// `interp alias path name ?masterPath? target ?arg …?`
fn interp_alias(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // 9.1 用语：slave/master → child/parent（rtcl 原 8.6 时代用词）。
    const USAGE: &str = "childPath childCmd ?parentPath parentCmd? ?arg ...?";
    need!(min args, 4, 2, "interp alias", USAGE);
    let path = args[2].as_str().to_string();
    // tclsh looks the slave up before it counts the words.
    find_checked(interp, &path)?;
    let name = args[3].as_str().to_string();
    if args.len() == 4 {
        return alias_describe(interp, &path, &name);
    }
    let master = args[4].as_str().to_string();
    if args.len() == 5 && master.is_empty() {
        return alias_delete(interp, &path, &name);
    }
    check!(args.len() == 5 => wa("interp alias", 2, args, USAGE));
    let target = match interp.find(&master) {
        Ok(p) => p,
        Err(failure) => return Err(failure.raise(interp)),
    };
    let s_names = path_names(&path).expect("found above");
    let t_names = path_names(&master).expect("found above");
    alias_create(interp, &path, &s_names, &name, target, &t_names, &args[5..])
}

/// Make the alias `name` in the interpreter at `path`: its words are
/// `rest` — the target command, then its fixed arguments — and they run in
/// the interpreter at `target`.  `s_names` and `t_names` are the paths of
/// the two as written from the interpreter making the alias.
fn alias_create(
    interp: &mut Interp,
    path: &str,
    s_names: &[String],
    name: &str,
    target: *mut Interp,
    t_names: &[String],
    rest: &[Value],
) -> Result<Value> {
    let words: Vec<String> = rest.iter().map(|v| v.as_str().to_string()).collect();
    let source = interp.find(path).expect("found by the caller");
    if source == target {
        // In the interpreter itself: an ordinary alias there, made there
        // — which refuses a loop of its own.
        let mut call: Vec<Value> = vec![Value::from_str("alias"), Value::from_str(name)];
        call.extend_from_slice(rest);
        return run_eval(interp, path, |s| {
            s.replace_command(name);
            s.remove_cross_alias(name);
            super::introspect::cmd_alias(s, &call)?;
            Ok(Value::from_str(name))
        });
    }
    // Where the target is, seen from the source: straight up — or up to
    // the interpreter making the alias, then down.
    let (up, down) = if t_names.len() <= s_names.len() && t_names == &s_names[..t_names.len()] {
        (s_names.len() - t_names.len(), Vec::new())
    } else {
        (s_names.len(), t_names.to_vec())
    };
    check!(alias_would_loop(source, name, target, &words) => alias_loop(name).raise(interp));
    let name = name.to_string();
    run(interp, path, move |s| {
        s.replace_command(&name);
        // 14.4（oracle TclPreventAliasLoop 的 Bug #641195 律，γ2 批）：
        // 新命令顶掉的名字是**子 interp 的路径命令**时，replace 即删
        // 该 interp——别名目标树里出现已亡成员 = 定义失败，命令清除，
        // `cannot define or rename alias "<name>": interpreter deleted`。
        if alias_target(s as *mut Interp, up, &down).is_none() {
            s.sub.cross_aliases.remove(&name);
            s.cmd.builtin_remove(&name);
            s.cmd_category_remove(&name);
            s.cmd_meta_remove(&name);
            s.sub
                .alias_tokens
                .retain(|_, k| k.as_str() != name.as_str());
            s.note_delete_command(&name);
            s.invalidate(InvalidationReason::TableMutated);
            return Err(Failure::new(
                format!(
                    "cannot define or rename alias \"{}\": interpreter deleted",
                    name
                ),
                "TCL OPERATION INTERP DELETED",
            ));
        }
        s.sub
            .cross_aliases
            .insert(name.clone(), CrossAlias { up, down, words });
        // 19.6（oracle aliasTable token 律，γ2 批）：表键占用（改名
        // 出走的旧记录仍持原名 token）→ 新记录 token 反复前置 `::`
        // 直到唯一；`interp aliases` 列 token。
        let mut token = name.clone();
        while s.sub.alias_tokens.contains_key(&token) {
            token = format!("::{}", token);
        }
        s.sub.alias_tokens.insert(token, name.clone());
        if s.cmd
            .builtin_insert(name.clone(), cross_alias_dispatch)
            .is_none()
        {
            s.note_new_command(&name);
        }
        s.cmd_category_insert(&name, CommandCategory::Extension);
        s.invalidate(InvalidationReason::TableMutated);
        Ok(Value::from_str(&name))
    })
}

// Tests ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use crate::interp::commands::compat::case_tests;

    #[test]
    fn lookup_index_option_quotes_list_element() {
        let mut interp = crate::interp::Interp::new();
        let ec = interp
            .eval(
                "proc T {s} { set ::errorCode NONE; set c [catch {uplevel 1 $s} r]; return [list $c $r [expr {[info exists ::errorCode] ? $::errorCode : {}}]] }\n\
                 lindex [T {string map {é e} déjà éÉ}] end",
            )
            .unwrap();
        assert_eq!(ec.as_str(), "TCL LOOKUP INDEX option {é e}");
    }

    #[test]
    fn cross_interp_error_derives_fresh_error_code() {
        let mut interp = crate::interp::Interp::new();
        let ec = interp
            .eval(
                "proc T {s} { set ::errorCode NONE; set c [catch {uplevel 1 $s} r]; return [list $c $r [expr {[info exists ::errorCode] ? $::errorCode : {}}]] }\n\
                 interp create h1\n\
                 interp hide h1 exec\n\
                 interp eval h1 {catch {interp invokehidden h1 exec echo x} m; set m}\n\
                 lindex [T {interp invokehidden h1 exec}] end",
            )
            .unwrap();
        assert_eq!(ec.as_str(), "TCL WRONGARGS");
    }

    #[test]
    fn safe_guard_can_precede_host_whitelist_mask() {
        let parent = crate::interp::Interp::new();
        let mut child = crate::interp::Interp::fork_child(&parent);
        child.apply_safe_escape_guard();
        assert_eq!(
            child.eval("llength [info commands open]").unwrap().as_str(),
            "1",
            "guard alone leaves file commands visible for host whitelisting"
        );
        assert_eq!(
            child
                .eval("catch {interp create evil} m; llength [info commands open]")
                .unwrap()
                .as_str(),
            "1"
        );
        assert_eq!(
            child.eval("catch {interp create evil}").unwrap().as_str(),
            "1",
            "safe guard still blocks non-safe child creation"
        );
        child.apply_safe_command_mask();
        assert_eq!(
            child.eval("llength [info commands open]").unwrap().as_str(),
            "0",
            "standard mask hides file commands"
        );
    }

    const CASES: &str = include_str!("data/interp_test_cases.txt");
    case_tests!(CASES,
        test_interp_create => "test_interp_create",
        test_interp_eval => "test_interp_eval",
        test_interp_isolation => "test_interp_isolation",
        test_interp_delete => "test_interp_delete",
        hidden_command_is_not_callable => "hidden_command_is_not_callable",
        hiding_is_thorough => "hiding_is_thorough",
        alias_into_the_parent => "alias_into_the_parent",
        alias_between_any_two => "alias_between_any_two",
        alias_loops_are_refused => "alias_loops_are_refused",
        renamed_and_nested => "renamed_and_nested",
        interp_multiple => "interp_multiple",
        #[cfg(feature = "exec")]
        safe_interpreter_cannot_exec => "safe_interpreter_cannot_exec",
    );
}
