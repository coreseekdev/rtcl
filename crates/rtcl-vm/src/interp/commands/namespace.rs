//! Namespace support for the rtcl interpreter.
//!
//! Tcl namespaces provide hierarchical scoping for commands and variables.
//! Namespace names are separated by `::`.  The global namespace is `::`.
//!
//! Name-resolution rules derived from tclsh 8.6.17:
//! * Runs of two or more colons are a single separator (`:::a::::b` and
//!   `a::b` denote the same namespace) — all resolution goes through
//!   [`normalise`].
//! * `namespace qualifiers`/`tail` split at the *final colon run* without
//!   otherwise transforming the string.
//! * Not-found messages depend on the subcommand: absolute names get a
//!   bare `namespace "::x" not found`, relative names the `... in "::y"`
//!   form; delete/forget/import have their own wordings.

use crate::error::{Error, ErrorCode, Result};
use crate::interp::commands::proc::move_alias_origins;
use crate::interp::error_code as ec;
use crate::interp::Rc;
use crate::interp::{Interp, InvalidationReason};
use crate::value::Value;
use core::fmt::Write as _;

/// Metadata for a single namespace.
#[derive(Debug, Clone, Default)]
pub(crate) struct NamespaceInfo {
    pub export_patterns: Vec<String>,
    /// Variables declared in this namespace (canonical flat keys, no
    /// leading `::`).  A bare `variable x` registers the name without
    /// creating storage — `namespace which -variable x` still resolves it,
    /// while `info exists` stays 0 (tclsh 8.6.17).
    /// Fx-hashed ([`crate::interp::varmap::VarSet`]): re-declared (and so
    /// re-inserted) on every method call through the `variable` prelink,
    /// and probed by `variable`/`namespace which`; std's SipHash insert
    /// was ~2% of the oo_bench2_vars profile.  Read order never leaks
    /// (the one walk sorts).
    pub variables: crate::interp::varmap::VarSet,
}

/// The full subcommand table (tclsh 8.6.17) — also the order used in the
/// `unknown or ambiguous subcommand` message.
const NS_SUBCOMMANDS: [&str; 19] = [
    "children",
    "code",
    "current",
    "delete",
    "ensemble",
    "eval",
    "exists",
    "export",
    "forget",
    "import",
    "inscope",
    "origin",
    "parent",
    "path",
    "qualifiers",
    "tail",
    "unknown",
    "upvar",
    "which",
];

/// `a, b, ..., or z` — tclsh's list rendering in error messages.
fn join_or(items: &[&str]) -> String {
    match items.len() {
        0 => String::new(),
        1 => items[0].to_string(),
        n => {
            let head = items[..n - 1].join(", ");
            format!("{}, or {}", head, items[n - 1])
        }
    }
}

/// Resolve a (possibly abbreviated) namespace subcommand.  Exact matches
/// win; otherwise a unique prefix is accepted (tclsh `namespace ch` →
/// `children`).
fn resolve_subcmd(sub: &str) -> Result<&'static str> {
    if let Some(exact) = NS_SUBCOMMANDS.iter().find(|s| **s == sub) {
        return Ok(exact);
    }
    let matches: Vec<&str> = NS_SUBCOMMANDS
        .iter()
        .filter(|s| s.starts_with(sub))
        .copied()
        .collect();
    if matches.len() == 1 {
        return Ok(matches[0]);
    }
    // tclsh lists only the matching candidates (all of them when none do)
    let candidates: &[&str] = if matches.is_empty() {
        &NS_SUBCOMMANDS
    } else {
        &matches
    };
    Err(Error::runtime(
        format!(
            "unknown or ambiguous subcommand \"{}\": must be {}",
            sub,
            join_or(candidates)
        ),
        ErrorCode::InvalidOp,
    ))
}

// ── namespace command ──────────────────────────────────────────────────

/// `namespace subcommand ?arg ...?`
pub fn cmd_namespace(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(Error::wrong_args_with_usage(
            "namespace",
            2,
            args.len(),
            "subcommand ?arg ...?",
        ));
    }
    let subcmd = resolve_subcmd(args[1].as_str())?;
    match subcmd {
        "children" => ns_children(interp, args),
        "code" => ns_code(interp, args),
        "current" => ns_current(interp, args),
        "delete" => ns_delete(interp, args),
        "ensemble" => ns_ensemble(interp, args),
        "eval" => ns_eval(interp, args),
        "exists" => ns_exists(interp, args),
        "export" => ns_export(interp, args),
        "forget" => ns_forget(interp, args),
        "import" => ns_import(interp, args),
        "inscope" => ns_inscope(interp, args),
        "origin" => ns_origin(interp, args),
        "parent" => ns_parent(interp, args),
        "path" => ns_path(interp, args),
        "qualifiers" => ns_qualifiers(args),
        "tail" => ns_tail(args),
        "unknown" => ns_unknown(interp, args),
        "upvar" => ns_upvar(interp, args),
        "which" => ns_which(interp, args),
        _ => unreachable!("resolve_subcmd validated"),
    }
}

/// Canonical flat key for a namespace-qualified *variable*: `qualify()`
/// yields `::ns::name`, but variable slots live in `Interp::globals`
/// alongside plain globals (`errorCode`, ...) keyed without the leading
/// `::` — matching the normalization `set ::ns::v` goes through in
/// `vars.rs`.
fn var_key(qualified: &str) -> String {
    qualified
        .strip_prefix("::")
        .unwrap_or(qualified)
        .to_string()
}

/// The local alias `variable`/`global` creates: everything after the last
/// run of two or more colons (`a::b:c` → `b:c`, `ns::` → the empty name).
/// Single colons are name characters.
pub(crate) fn split_var_tail(name: &str) -> &str {
    match name.rfind("::") {
        None => name,
        Some(i) => &name[i + 2..],
    }
}

/// `variable ?name ?value? ...?`
/// Resolve a `variable`-link declaration: (canonical variable key,
/// parent-namespace part).  A pure string function of (ns, name),
/// memoised in `var_link_cache` — shared by `cmd_variable` and the OO
/// method prelink (which installs the same link without dispatching the
/// command per call).
// perf-lint:expect(PERF001, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
pub(crate) fn resolve_var_link(
    interp: &mut Interp,
    ns: &str,
    raw_name: &str,
) -> (perf_guard::SymId, perf_guard::SymId) {
    const VAR_LINK_CACHE_MAX: usize = 1024;
    {
        let memo = interp.cc.var_link_cache.get(ns);
        if let Some(&(q, np)) = memo.and_then(|inner| inner.get(raw_name)) {
            // `SymId`-valued memo: a hit copies two 4-byte handles, zero
            // allocations and zero refcount traffic.
            return (q, np);
        }
    }
    // A leading `::` in a variable name is absolute: the declaration
    // creates/links that global variable, ignoring the current namespace
    // (var-7.6: `namespace eval ns {variable ::newvar cheers!}` defines
    // ::newvar).
    let eff_ns: &str = if raw_name.starts_with("::") { "::" } else { ns };
    let qualified = if raw_name.is_empty() {
        if eff_ns == "::" {
            String::new()
        } else {
            var_key(&format!("{}::", eff_ns))
        }
    } else {
        // 链接键 = 结构拼接：raw_name 按 tclsh 分段（split_ns_tail——
        // `::` 串分隔、尾段单冒号属名字、尾 `::` 串 = 空名），quals 并
        // 入 ns 路径、tail 逐字保留。`variable :` 的名字就是 `:`
        // （var-7.13——ns tnv 键 `tnv:::`、相对 `:` 可读写回；绝对形
        // `::tnv:::` 是 tnv 的**空名**变量，tclsh 的解析/打印本就
        // 不闭环）；`variable ns::` 名字是空串（var-7.12——键 `ns::`）。
        // 旧实现 qualify+ends_with 修补把 `:` 吞成空名（trv_p11 ①）。
        let (quals, tail) = split_ns_tail(raw_name);
        let ns_path = if quals.is_empty() {
            eff_ns.to_string()
        } else {
            qualify(eff_ns, quals)
        };
        let base = ns_path.strip_prefix("::").unwrap_or(&ns_path);
        if base.is_empty() {
            tail.to_string()
        } else {
            format!("{}::{}", base, tail)
        }
    };
    let ns_part = if raw_name.is_empty() {
        eff_ns.to_string()
    } else {
        // 名字的宿主 ns：分段 quals 的路径并入当前 ns（与键的拼接同一
        // 分段——旧 parent_of 走 normalise 的整名归一，尾串/单冒号形
        // 畸变）。
        let (quals, _) = split_ns_tail(raw_name);
        if quals.is_empty() {
            eff_ns.to_string()
        } else {
            qualify(eff_ns, quals)
        }
    };
    if interp.cc.var_link_cache.len() >= VAR_LINK_CACHE_MAX {
        interp.cc.var_link_cache.clear();
    }
    let qid = interp.syms.borrow_mut().intern(qualified.as_str());
    let npid = interp.syms.borrow_mut().intern(ns_part.as_str());
    const VAR_LINK_NS_MAX: usize = 256;
    let inner = interp.cc.var_link_cache.entry(ns.to_string()).or_default();
    if inner.len() >= VAR_LINK_NS_MAX {
        // Per-namespace bound: the outer map is capped at 1024 namespaces,
        // but a script can declare unbounded distinct names in one ns.
        inner.clear();
    }
    inner.insert(raw_name.to_string(), (qid, npid));
    (qid, npid)
}

pub fn cmd_variable(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        // Bare `variable` is a no-op (var-7.16, var-7.17).
        return Ok(Value::empty());
    }

    let ns = interp.current_namespace.clone();
    let mut i = 1;
    while i < args.len() {
        let raw_name = args[i].as_str();
        // 数组元素形名拒绝（oracle Tcl_VariableObjCmd：LOCAL_ELEMENT
        // ——`variable a(b)` → can't define "a(b)"）。
        if crate::interp::util::split_array_ref(raw_name).is_some() {
            crate::interp::commands::list::set_error_code(interp, ec::TCL_UPVAR_LOCAL_ELEMENT);
            return Err(Error::runtime(
                format!(
                    "can't define \"{}\": name refers to an element in an array",
                    raw_name
                ),
                ErrorCode::Generic,
            ));
        }
        // Flat key: normalise collapses colon runs, but a TRAILING run
        // names the empty variable in that namespace, so it is restored
        // (`variable test_ns_var::` declares test_ns_var's "" variable —
        // var-7.12; `variable :` is a plain name — var-7.13).  The
        // resolution is a pure string function of (ns, name): memoised in
        // `var_link_cache` — a hot method body re-declares its `variable`
        // links on every call, and the qualified-key + parent computation
        // allocated three strings per declaration (profiled: ~25% of an
        // OO method-call bench).  The live checks below (parent exists,
        // variable-set insert, upvar link) stay per-call.
        let ns_s = interp.syms.borrow().get(ns).to_string();
        let (qualified, ns_part) = resolve_var_link(interp, &ns_s, raw_name);
        let ns_part_is_root = ns_part == interp.ns_root;
        if !ns_part_is_root {
            let np_s = interp.syms.borrow().get(ns_part).to_string();
            interp.ensure_ns_materialized(&np_s);
        }
        if !ns_part_is_root
            && !interp
                .ns
                .namespaces
                .contains_key(interp.syms.borrow().get(ns_part))
        {
            // 自删体帧窗口（namespace delete [namespace current] 后）：
            // `variable` 声明落进**垂死**的当前 ns——oracle 静默接受
            // （n8 tst3 钉形：不报错、随体消亡）；其他缺失 ns 仍报。
            // 动词分臂（var_link_matrix U18/U19 钉形）：proc 级 =
            // "can't access"（链接面的 ObjMakeUpvar access 查找先撞）、
            // eval 级 = "can't define"（Tcl_VariableObjCmd define 查找）。
            if ns_part != interp.current_namespace {
                let in_proc = interp.var_frame_idx().is_some();
                crate::interp::commands::list::set_error_code(
                    interp,
                    &ec::lookup_varname(&raw_name),
                );
                return Err(Error::runtime(
                    format!(
                        "can't {} \"{}\": parent namespace doesn't exist",
                        if in_proc { "access" } else { "define" },
                        raw_name
                    ),
                    ErrorCode::Generic,
                ));
            }
            i += if i + 1 < args.len() { 2 } else { 1 };
            continue;
        }

        // If an initial value is provided, set it.  A bare `variable name`
        // declares the link without creating the variable (tclsh:
        // `namespace eval n {variable v}; info exists n::v` → 0).
        let init_value = if i + 1 < args.len() {
            let val = args[i + 1].clone();
            let q_owned = interp.syms.borrow().get(qualified).to_string();
            // C1：同名已是链接 Var（先 upvar 后 variable——E5 钉形）→
            // 值写穿链接（oracle：variable 对链接 Var 赋值落目标）。
            let q_key = interp.follow_flat_key(q_owned);
            interp.global_insert(q_key, val);
            // X13/io-44.2（oracle Tcl_VariableObjCmd 律 2026-12-09）：
            // 带值声明 = Tcl_SetVar2Ex 面——write trace 必须火。原形
            // global_insert 裸插旁路 trace 机制 → vwait 盯被声明变量
            // 永等（io-44.2 bgerror handler `variable x $msg` 写 ::x
            // 不触发 vwait 停旗 → gaveup；tbg 钉形 = oracle 双
            // TRACE-FIRED）。键面写 + 显式 write trace 火（set_var 的
            // ns 再解析会 mangling 尾单冒号名——var-7.13 的 tnv:::）。
            if interp.debug.n_trace_hosts != 0 {
                interp.fire_traces(raw_name, None, "write").map_err(|e| {
                    crate::error::Error::runtime(
                        format!("can't set \"{}\": {}", raw_name, e),
                        crate::error::ErrorCode::Generic,
                    )
                })?;
            }
            i += 2;
            Some(args[i - 1].clone())
        } else {
            // 无值声明落「已声明未定义」ns 变量槽——note 在下方
            // var_frame_idx 分支统一做（C1 止血：此处与 eval 臂重复调
            // 用两次，8c09c18b 未查到根因时的重复痕迹）。
            i += 1;
            None
        };

        // Register the name in the OWNING namespace's variable table.
        if let Some(info) = interp
            .ns
            .namespaces
            .get_mut(interp.syms.borrow().get(ns_part))
        {
            info.variables
                .insert(interp.syms.borrow().get(qualified).to_string());
        }

        // If we're inside a proc, create an upvar link from the local
        // name to the namespace-qualified global name.  An initial value
        // also seeds a real local: the tclsh link is a refcounted shared
        // Var, so the local keeps the value even if the namespace (and its
        // variable) is deleted while the proc runs (46.8).
        if interp.var_frame_idx().is_none() {
            // C1 链接 Var 化（2026-12-06）：eval 级 `variable` = **创建
            // ns 变量本体**（oracle Tcl_VariableObjCmd 的
            // TCL_NAMESPACE_ONLY 查找——体帧无 local 表，裸名解析本就落
            // 当前 ns 表；无值的声明落 phantom，链接无关）。原
            // 原瞬态重定向旁表随 C1 退役——`variable v; set v`
            // 经 canonical_global 直达 ns 变量条目；`variable v` 后
            // `upvar X v` 由 upvar 安装点把**ns 变量条目转链**（oracle
            // 语义 ①：绝对名跟随——var_link_matrix s1/s3）。
            // 无值声明落「已声明未定义」ns 变量槽（oracle 钉形：info
            // vars 即列、read/write trace 可挂、info exists=0——9.1
            // tcltest 的 EstablishAutoConfigureTraces 全程在 eval 级
            // （var_frame_idx=None）跑，此槽位 = read-trace 链的落点；
            // phantom has_value 过滤保 info exists 语义）。C1：已是链
            // 接 Var 的名（E5 形）note 随链落目标条目。
            {
                let q_str = interp.syms.borrow().get(qualified).to_string();
                let q_key = interp.follow_flat_key(q_str);
                interp.global_note_phantom(&q_key);
            }
        } else {
            let local_name = split_var_tail(raw_name).to_string();
            let frame_idx = interp.frames.len() - 1;
            // The alias name leaves the slot model (links and slot cells
            // don't alias) — link-only aliasing keeps the frame's other
            // slots on their compiled fast path.
            let vlink = crate::interp::UpvarLink::Global(qualified);
            interp.degrade_frame_link(frame_idx, &local_name, &vlink);
            let local_sym = interp.syms.borrow_mut().intern(local_name.as_str());
            interp.frames[frame_idx]
                .upvars
                .insert(local_sym, crate::interp::UpvarLink::Global(qualified));
            interp.shadow_prelink_var(frame_idx, &local_name);
            // C1：proc 级声明 = **创建 ns 变量本体**（oracle：NSPVAR 位
            // 的 Var 在 ns 表——V5 钉形：proc 退出后 which -variable 仍
            // 见、info exists 0；keep-alive 判据 = 声明集
            // NamespaceInfo.variables 声明集——旁表退役）。限定外链
            // （trv_p11-⑤ 钉形：proc
            // 内 `variable ::dn::fv` 后外删 ::dn——变量随 delete 亡）在
            // delete 面按「声明集 + 活体」判定，不在此特判。
            {
                let q_str = interp.syms.borrow().get(qualified).to_string();
                let q_key = interp.follow_flat_key(q_str);
                interp.global_note_phantom(&q_key);
            }
            // The alias name is in the proc's variable table (tclsh's
            // `info vars` lists linked variables — var-7.12's `{{}}`,
            // var-7.13's `:`): seed a placeholder when a copy exists to
            // mirror (an initial value, or the namespace variable is
            // already set).  A bare declaration of a not-yet-set
            // variable seeds no value (`info exists` → 0), but the link
            // is a frame-table entry all the same — log it so the
            // hash-order replay lists it.
            // D1 步骤 1：读经 arena。
            let seeded = match &init_value {
                Some(val) => Some(val.clone()),
                None => interp
                    .global_get(interp.syms.borrow().get(qualified))
                    .cloned(),
            };
            match seeded {
                Some(val) => {
                    super::super::vars::frame_local_insert(
                        &mut interp.frames[frame_idx],
                        local_name.clone(),
                        val,
                    );
                }
                None => {
                    super::super::vars::frame_log_link(&mut interp.frames[frame_idx], &local_name);
                }
            }
        }
        // X13/io-44.2（oracle Tcl_VariableObjCmd 律 2026-12-09）：带值
        // 声明 = Tcl_SetVar2Ex 面——write trace 必须火。原形
        // global_insert 裸插旁路 trace 机制 → vwait 盯被声明变量永等
        // （io-44.2 bgerror handler `variable x $msg` 写 ::x 不触发
        // vwait 停旗 → gaveup；tbg 钉形 = oracle 双 TRACE-FIRED）。
        // 火点在链接/槽位安置**之后**（proc 帧内 resolve_loc 经链落
        // 全局，::x 上的 trace 方可见——tbg 单命令钉形）。
        if init_value.is_some() && interp.debug.n_trace_hosts != 0 {
            interp.fire_traces(raw_name, None, "write").map_err(|e| {
                crate::error::Error::runtime(
                    format!("can't set \"{}\": {}", raw_name, e),
                    crate::error::ErrorCode::Generic,
                )
            })?;
        }
    }
    Ok(Value::empty())
}

// ── subcommand implementations ─────────────────────────────────────────

/// `namespace eval name arg ?arg...?`
fn ns_eval(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 4 {
        return Err(Error::wrong_args_with_usage(
            "namespace eval",
            4,
            args.len(),
            "name arg ?arg...?",
        ));
    }

    let ns_name = args[2].as_str();
    if ns_name.is_empty() && interp.syms.borrow().get(interp.current_namespace) != "::" {
        return Err(Error::runtime(
            "can't create namespace \"\": only global namespace can have empty name",
            ErrorCode::InvalidOp,
        ));
    }
    let qualified = qualify(interp.syms.borrow().get(interp.current_namespace), ns_name);

    // An absolute `namespace eval ::x` against a namespace whose deferred
    // self-delete is pending creates a NEW namespace incarnation: finish
    // the old dying teardown now so the fresh namespace survives the old
    // body's exit (ns_zombie_rebuild shape4). Relative re-creation remains
    // under the dying namespace and is reaped with it.
    if ns_name.starts_with("::")
        && interp.ns.ns_dying.contains(&qualified)
        && interp.ns.ns_deferred_delete.iter().any(|n| n == &qualified)
    {
        resurrect_deferred_namespace(interp, &qualified);
    }

    // D-2 residual (oracle pins d2_rebuild*, 2026-11-29): a RELATIVE
    // ns eval whose parent namespace is a dead zombie (self-deleted
    // inside its own still-active `namespace eval` body) creates the
    // missing chain UNDER the zombie — tclsh kills that tree with the
    // zombie at the enclosing frame's exit.  Record the created
    // registrations; the zombie's own frame exit consumes them.  An
    // ABS-path eval parents at the root (alive) and survives.
    let parent_ns = if ns_name.starts_with("::") {
        "::".to_string()
    } else {
        interp
            .syms
            .borrow()
            .get(interp.current_namespace)
            .to_string()
    };
    let parent_dead = parent_ns != "::" && !interp.ns_exists(&parent_ns);
    let mut zombie_chain: Vec<String> = Vec::new();
    if parent_dead {
        let mut node = String::new();
        for part in qualified[2..].split("::") {
            node.push_str("::");
            node.push_str(part);
            zombie_chain.push(node.clone());
        }
    }

    // Ensure the namespace exists (create it and all ancestors)
    ensure_namespace(interp, &qualified);

    if parent_dead {
        for node in zombie_chain {
            if interp.ns.namespaces.contains_key(&node)
                && !interp.ns.ns_zombie_children.iter().any(|(_, c)| c == &node)
            {
                interp
                    .ns
                    .ns_zombie_children
                    .push((parent_ns.clone(), node.clone()));
            }
        }
    }

    // Concatenate remaining args into the body
    let (body, body_cl) = if args.len() == 4 {
        (args[3].as_str().to_string(), args[3].cl_locs())
    } else {
        (
            args[3..]
                .iter()
                .map(|a| a.as_str())
                .collect::<Vec<&str>>()
                .join(" "),
            None,
        )
    };

    // Push namespace context.  tclsh's namespace eval pushes a varFrame
    // visible to `info level 0` as the ns-eval command's source text
    // (25.9), and its exit appends
    // `(in namespace eval "<qualified>" script line N)` on error (25.6).
    // X15/B 批（oracle 栈位律 2026-12-08）：ns eval 体 = **真帧**——
    // bare `info frame` 计数 2（T-bare 1）、`info level` 体 1、负层
    // -1 = 体帧（E0/Em1 钉形）。变量解析律不动：真帧的 ns_depth =
    // **开体前**计数（scope_frame_idx 的 `f.ns_depth >= ns_open` 门
    // 判假 → 未限定名仍落 ns 表——原 ns_level0 交错算术的原语义平移
    // 到帧上）。帧 provenance：body word 锚定捕获（E0 绝对行 +
    // file 键——body_provenance 同 cmd_proc/cmd_apply）；proc_name =
    // None（oracle ns 帧无 proc 键）；level0 = 调用词（info level 0 =
    // ns-eval 命令文本——ns_call_text 同源）。
    // Resolve TIP #280 provenance BEFORE pushing the namespace eval frame.
    let prov = if args.len() == 4 {
        interp.resolve_script_provenance(3, &args[3], args.len())
    } else {
        (crate::interp::tip280::CmdFrameKind::Eval, None, 1)
    };
    let level0_text = interp.cur_cmd_text.slice(&interp.cur_source).to_string();
    let call_text = Value::from_list(args).as_str().to_string();
    let result = eval_namespace_body(
        interp,
        &qualified,
        &body,
        body_cl,
        prov,
        level0_text,
        call_text,
    );
    // Drop the kept-alive variables of a self-deleted namespace with the
    // declaring body（keep 生命周期 = 声明体剩余段）。`upvar` 链接
    // （ns 变量条目上的 Var.link）随命名空间本体存活——var-3.10 的
    // `set foo::bar` 体退出后仍随链；目标被删树的链接死链由解析面派生
    // （deaden_links_under 注记）。
    let flat_prefix = var_key(&format!("{}::", qualified));
    if !flat_prefix.is_empty() {
        let mut i = 0;
        while i < interp.ns.ns_eval_keep.len() {
            if interp.ns.ns_eval_keep[i].starts_with(&flat_prefix) {
                let key = interp.ns.ns_eval_keep.swap_remove(i);
                // D1 步骤 1：删经 global_remove（双删）。
                interp.global_remove(&key);
            } else {
                i += 1;
            }
        }
        // C1 重建移交面：值未被重建体重写的旧表变量随体退出清场（值
        // 已改写 = 重建体自己的变量——存，E/F 钉形；值快照比较——
        // unset 哨兵 = 快照时无值，现存值也算「已改写」）。未匹配本
        // 前缀的条目原样留下（外层体的生命周期）。
        let mut j = 0;
        while j < interp.ns.ns_eval_keep_rebuild.len() {
            let (key, snap) = &interp.ns.ns_eval_keep_rebuild[j];
            if key.starts_with(&flat_prefix) {
                let same = interp
                    .global_get(key)
                    .map(|v| v.same_allocation(snap))
                    .unwrap_or(false);
                let entry = interp.ns.ns_eval_keep_rebuild.swap_remove(j);
                if same {
                    // 值未变 = 旧表变量本体 → 清。
                    interp.global_remove(&entry.0);
                }
            } else {
                j += 1;
            }
        }
        // D-2（帧视图）：体中自删 → 死者 ns 名下的 globals 残留 = 体
        // 帧视图，随体消亡（ns_delete 已清 pre-delete 键；此处清
        // post-delete 写入——tclsh sd1-A/E 实证 info globals 无残留）。
        // 【残差收口 2026-11-29，oracle d2_rebuild* 钉形】体中在死名下
        // 重建的 ns 树**随僵尸一同消亡**（tclsh：体退出后 exists=0、
        // 变量/命令全空；abs 路径重建锚根存活，不在此列）——重建登记
        // 随本帧退出摘除，清扫照跑不跳过。
        let cmd_prefix = format!("{}::", qualified);
        let zombie_mine: Vec<String> = if interp.ns.ns_zombie_children.is_empty() {
            Vec::new()
        } else {
            let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut interp.ns.ns_zombie_children)
                .into_iter()
                .partition(|(z, _)| z == &*qualified || z.starts_with(&cmd_prefix));
            interp.ns.ns_zombie_children = rest;
            mine.into_iter().map(|(_, c)| c).collect()
        };
        if interp.ns.namespaces.get(&*qualified).is_none() || !zombie_mine.is_empty() {
            // 垂死窗口的命令残留同规则（oracle n8 tst4：名单外新建命令
            // 只活到体帧退出；复活名单也在此收敛）。
            interp.ns.ns_resurrect_cmds.remove(qualified.as_str());
            let dead_cmd_keys: Vec<String> = interp
                .cmd
                .entries
                .keys()
                .filter(|k| k.starts_with(&cmd_prefix))
                .cloned()
                .collect();
            if !dead_cmd_keys.is_empty() {
                for k in &dead_cmd_keys {
                    interp.cmd.entries.remove(k);
                    interp.command_categories.remove(k);
                    interp.command_meta.remove(k);
                    interp.note_delete_command(k);
                }
                interp.invalidate(InvalidationReason::TableMutated);
            }
            // D1 步骤 1：purge 经 global_purge_prefix（arena 枚举 + 逐
            // 键双删，数组位/元素计数随键清理——与旧 globals.keys() 扫
            // 描 + array_globals/elem_counts 清理同构）。
            interp.global_purge_prefix(flat_prefix.as_str());
            if !zombie_mine.is_empty() {
                // 重建链登记摘除：僵尸名本身 + 体内在其名下新建的整棵
                // 子树（ns_order 残项无害——children 按 namespaces 表
                // 过滤，与 ns_delete inside 臂同口径）。
                interp
                    .ns
                    .namespaces
                    .retain(|k, _| k != &*qualified && !k.starts_with(&cmd_prefix));
            }
        }
    }
    if let Err(e) = &result {
        if interp.err_is_error(e) {
            // CALL 条目由体内日志事件按 ns-eval 调用词追加；这里只挂
            // 错误出口的特殊帧。词替换 defer 形态（属主命令帧挂起，
            // err_line 停在最内层日志单元——内容单元/嵌套 proc 体——的
            // 坐标）读挂起帧载好的**体相对行**（挂起点已按
            // 属主行 + 内容行 - 1 折算：we5 `set r [boomq]`@2 +
            // boomq 帧@1 → 2；ei_line_attribution D `set x [`@1 +
            // nosuch@2 → 2——两形同为体行 2，tclsh 一致）。无挂起
            // （内层日志已顶替）维持 err_line 口径。
            let tag = format!("in namespace eval \"{}\" script", qualified);
            let pending_rel = interp.error_state.pending_top_rel_line();
            match pending_rel {
                Some(n) => interp.err_exit_frame_at(&tag, n),
                None => interp.err_exit_frame(&tag),
            }
        }
    }
    result
}

/// Evaluate `body` as a namespace-body frame in `qualified` (tclsh
/// `TclPushStackFrame` with the namespace's variable table): pushes one
/// `info level` frame whose level-0 text is `level0_text`, resolves
/// unqualified variables in the namespace table, and lets `upvar 0`
/// aliases persist there past the body's exit.  Shared by `namespace
/// eval` and the OO `eval` method (oo-3.5a).
pub(crate) fn eval_namespace_body(
    interp: &mut Interp,
    qualified: &str,
    body: &str,
    body_cl: Option<Rc<[u32]>>,
    prov: (crate::interp::tip280::CmdFrameKind, Option<Rc<str>>, usize),
    level0_text: String,
    call_text: String,
) -> Result<Value> {
    interp.ns.ns_level0.push(level0_text);
    let ns_fid = interp.alloc_frame_id();
    interp.ns.ns_stack.push(qualified.to_string());
    interp.ns.ns_frame_ids.push(ns_fid);
    interp.record_ns_frame_epoch(qualified, ns_fid);
    interp.ns.ns_call_text.push(call_text);
    let prev = std::mem::replace(
        &mut interp.current_namespace,
        interp.syms.borrow_mut().intern(qualified),
    );
    let saved_phys = std::mem::replace(&mut interp.phys_call_frame, (ns_fid, None, None));
    // 顶层 slot 单元（C2'）：ns 体运行期间悬挂 ts——ns 体变量的解析规则
    // 是 ns 表（ts 分支会劫持，gen_basic 实证）。悬挂前 flush（pending
    // 落全局，ns 体变更叠加其上）；恢复后 invalidate（ns 体直写全局，
    // 恢复副本 stale——flush 会反向覆盖，只能失效拉新）。
    if interp.top_slots.is_some() {
        interp.top_flush();
    }
    let saved_ts = interp.top_slots.take();
    let result = interp.eval_site_script_prov(
        super::super::eval_site::EvalSite::NamespaceBody,
        body,
        body_cl,
        prov.0,
        prov.1,
        prov.2,
    );
    interp.phys_call_frame = saved_phys;
    interp.top_slots = saved_ts;
    if interp.top_slots.is_some() {
        interp.top_invalidate();
    }
    interp.current_namespace = prev;
    interp.ns.ns_stack.pop();
    interp.ns.ns_frame_ids.pop();
    interp.ns.ns_level0.pop();
    interp.ns.ns_call_text.pop();
    interp.finish_deferred_ns_deletes();
    result
}

/// Evaluate an **argv word vector** in a namespace-body scope (the same
/// scope primitive as [`eval_namespace_body`], for `Tcl_EvalObjv`-style
/// definition-word dispatch): the definition words get a real Tcl level
/// whose namespace is `qualified`, so `uplevel 1` from a word's proc body
/// returns to the definition context (oo-28.1/36.9).
pub(crate) fn dispatch_in_namespace_body(
    interp: &mut Interp,
    qualified: &str,
    words: &[Value],
    level0_text: String,
    call_text: String,
) -> Result<Value> {
    interp.ns.ns_level0.push(level0_text);
    let ns_fid = interp.alloc_frame_id();
    interp.ns.ns_stack.push(qualified.to_string());
    interp.ns.ns_frame_ids.push(ns_fid);
    interp.record_ns_frame_epoch(qualified, ns_fid);
    interp.ns.ns_call_text.push(call_text);
    let prev = std::mem::replace(
        &mut interp.current_namespace,
        interp.syms.borrow_mut().intern(qualified),
    );
    let saved_phys = std::mem::replace(&mut interp.phys_call_frame, (ns_fid, None, None));
    if interp.top_slots.is_some() {
        interp.top_flush();
    }
    let saved_ts = interp.top_slots.take();
    let result = interp.dispatch_values(words);
    interp.phys_call_frame = saved_phys;
    interp.top_slots = saved_ts;
    if interp.top_slots.is_some() {
        interp.top_invalidate();
    }
    interp.current_namespace = prev;
    interp.ns.ns_stack.pop();
    interp.ns.ns_frame_ids.pop();
    interp.ns.ns_level0.pop();
    interp.ns.ns_call_text.pop();
    interp.finish_deferred_ns_deletes();
    result
}

/// `namespace current` — no arguments allowed.
fn ns_current(interp: &Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 2 {
        return Err(Error::wrong_args_with_usage(
            "namespace current",
            2,
            args.len(),
            "",
        ));
    }
    Ok(Value::from_str(
        interp.syms.borrow().get(interp.current_namespace),
    ))
}

/// `namespace delete ?name ...?`
///
/// Each name must exist (message names the argument *as typed*); `::`
/// itself is silently ignored (tclsh: rc 0, no error).
fn ns_delete(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // Pass 1 (Tcl 9.1 `tclNamesp.c:NamespaceDeleteCmd`): resolve EVERY
    // namespace argument before deleting anything.  Any unknown namespace — or
    // any namespace already inside a dying tree (`NS_DYING`, e.g.
    // `namespace delete ::testing::def {}` inside `::testing`'s delete trace
    // in `namespace-56.2`) — errors immediately without touching later args.
    let mut targets: Vec<String> = Vec::with_capacity(args.len().saturating_sub(2));
    for arg in &args[2..] {
        let typed = arg.as_str();
        let qualified = qualify(interp.syms.borrow().get(interp.current_namespace), typed);
        if qualified == "::" {
            targets.push(qualified);
            continue;
        }
        let in_dying = interp
            .ns
            .ns_dying
            .iter()
            .any(|d| qualified == *d || qualified.starts_with(&format!("{}::", d)));
        if in_dying {
            return Err(Error::runtime(
                format!(
                    "unknown namespace \"{}\" in namespace delete command",
                    typed
                ),
                ErrorCode::NotFound,
            ));
        }
        interp.ensure_ns_materialized(&qualified);
        if !interp.ns.namespaces.contains_key(&qualified) {
            return Err(Error::runtime(
                format!(
                    "unknown namespace \"{}\" in namespace delete command",
                    typed
                ),
                ErrorCode::NotFound,
            ));
        }
        targets.push(qualified);
    }

    // Pass 2: delete each resolved target in order, skipping duplicates or
    // targets already removed by an earlier delete/trace in the same call.
    let mut root_teardown = false;
    for qualified in targets {
        if qualified == "::" {
            root_teardown = true;
            continue;
        }
        if !interp.ns.namespaces.contains_key(&qualified) || interp.ns.ns_dying.contains(&qualified)
        {
            continue;
        }
        // Remove the namespace and all children — two-phase (tclsh
        // Tcl_DeleteNamespace/TclTeardownNamespace): from OUTSIDE, the
        // namespace first only loses its *visibility* (NS_DYING: `exists`
        // is 0, require_ns rejects) while the entity — command/var tables
        // and the parent's child-table entry — stays live until the delete
        // traces have all run (nukeQueue approximation: the deferred nuke
        // lands at the end of this loop iteration).  A delete initiated
        // from inside the tree (activationCount > 0 in tclsh) unlinks from
        // the parent's child table immediately.
        // perf-lint:expect(PERF012, reason = "once-per-operation prefix construction")
        let prefix = format!("{}::", qualified);
        // Old incarnation identity: every name in the torn-down tree
        // gets a new epoch so suspended/active frames can detect NS_DYING.
        let doomed_epochs: Vec<String> = interp
            .ns
            .namespaces
            .keys()
            .filter(|k| *k == &qualified || k.starts_with(&prefix))
            .cloned()
            .collect();
        for k in doomed_epochs {
            interp.bump_ns_epoch(&k);
        }
        interp.bump_ns_epoch(&qualified);
        let inside = interp.syms.borrow().get(interp.current_namespace) == qualified
            || interp
                .syms
                .borrow()
                .get(interp.current_namespace)
                .starts_with(&prefix)
            || interp.ns.ns_force_inside_name.as_deref() == Some(qualified.as_str());
        // Tcl_DeleteNamespace: when active call frames or namespace-eval
        // scopes still reference this namespace, mark it dying and defer
        // teardown until the last such frame/scope exits; contents remain
        // usable from those active frames meanwhile.
        if !interp.ns.ns_force_teardown && interp.ns_has_active_scope(&qualified) {
            interp.ns.ns_dying.insert(qualified.clone());
            if !interp.ns.ns_deferred_delete.contains(&qualified) {
                interp.ns.ns_deferred_delete.push(qualified.clone());
            }
            // Preserve whether deletion was initiated from inside the tree;
            // the replay at scope exit runs after current_namespace has been
            // restored, so the inside distinction (commands removed before
            // delete traces — trace-34.5) must be carried across the defer.
            if inside {
                interp.ns.ns_deferred_inside.insert(qualified.clone());
            } else {
                interp.ns.ns_deferred_inside.remove(&qualified);
            }
            // Tcl bug 24d7f1a695 self-delete window: recreating one of the
            // vanished command names resurrects the namespace name (new
            // empty namespace) — record the eligible names as the
            // immediate-teardown path does.
            let mut dead_cmd_keys: Vec<String> = interp
                .cmd
                .entries
                .keys()
                .filter(|k| *k == &qualified || k.starts_with(&prefix))
                .cloned()
                .collect();
            dead_cmd_keys.sort();
            dead_cmd_keys.dedup();
            if !dead_cmd_keys.is_empty() {
                interp
                    .ns
                    .ns_resurrect_cmds
                    .insert(qualified.clone(), dead_cmd_keys.into_iter().collect());
            }
            continue;
        }
        // C1 存活窗口泛化（var_link_matrix U7-U10 钉形）：本树的任一
        // ns-eval 体帧仍开 → **全表**存活至声明体退出（oracle 的体帧持
        // ns——不只 `variable` 声明的变量；外删遇活体同面 U10）。体退
        // 出的 D-2 前缀清扫收场。
        let live_body = interp
            .ns
            .ns_stack
            .iter()
            .any(|ns| ns == &qualified || ns.starts_with(&prefix));
        if inside {
            interp
                .ns
                .namespaces
                .retain(|k, _| k != &qualified && !k.starts_with(&prefix));
        } else {
            interp.ns.ns_dying.insert(qualified.clone());
        }
        // ::oo 命名子路径的子表删除事件（ARCH-TODO B1 止血挂账：原
        // 只有 detach_object 漏斗——`namespace delete ::oo::tmp` 后
        // tmp 残留 children 列表，oracle 当场证伪 2026-12-05）。子 ns
        // 的删除不连锁（::oo::X::Y 不是 ::oo 的直接子表成员）。
        crate::interp::object_system::record_ns_delete(interp, &qualified);
        // 本命名空间自己的 path 随其消亡；**其他**命名空间引用本树的
        // path 条目延迟到命令删除 trace 之后再摘（tclsh 的删除回调
        // 仍可经 path 解析到正在拆除的命令——namespace-7.9/51.13）。
        interp
            .ns
            .ns_command_path
            .retain(|k, _| k != &qualified && !k.starts_with(&prefix));
        // Imports pointing into the dying tree are commands in *other*
        // namespaces; retiring them through the command mutation choke
        // fires their delete traces (namespace-55.2).
        let tree = qualified.trim_start_matches("::");
        let tree_prefix = format!("{}::", tree);
        let doomed_aliases: Vec<String> = interp
            .cmd
            .alias_iter()
            .filter(|(_, origin)| {
                let mut key = origin.to_string();
                for _ in 0..64 {
                    let k = key.trim_start_matches("::");
                    if k == tree || k.starts_with(tree_prefix.as_str()) {
                        return true;
                    }
                    match interp.cmd.alias_get(&key) {
                        Some(next) => key = next.to_string(),
                        None => break,
                    }
                }
                false
            })
            .map(|(alias, _)| alias.clone())
            .collect();
        for alias in doomed_aliases {
            interp.cmd_mutate(&alias, "")?;
        }
        // C1：原前缀清除旁表退役（keep-alive 判据 =
        // 声明集 NamespaceInfo.variables + 活体检查，见下）。
        // ...and any names its ancestors declared pointing into it
        if let Some(parent) = interp.ns.namespaces.get_mut("::") {
            let child_prefix = var_key(&prefix);
            parent.variables.retain(|v| !v.starts_with(&child_prefix));
        }

        // The *initiating* frame keeps the deleted name as its current
        // namespace until it exits (tclsh: after
        // `namespace delete [namespace current]`, `namespace current`
        // still reports the deleted namespace both in the eval body and in
        // a proc frame; `namespace exists` is 0 for it).  Only the delete
        // trace callbacks below run fresh in `::` (34.4/34.5).
        // (`inside` is computed above, at the visibility-removal step.)
        let var_prefix = var_key(&prefix);

        // Aliases pointing into the dying tree go dead first: reads keep
        // the seeded local copy for an INSIDE-initiated delete (tclsh
        // teardown deferral), an outside delete seeds nothing — reads
        // through the alias fail (var-1.15/1.16/trv_p11 ⑤).
        interp.deaden_links_under(&var_prefix, inside);

        // ── Variables go first (tclsh order) ──
        // Each variable is removed BEFORE its unset trace fires, and the
        // not-yet-processed variables are still visible to `info vars`
        // during the callback (18.4's count).  Element keys collapse into
        // their base (tclsh unsets the whole Var once).
        let mut bases: Vec<String> = Vec::new();
        // D1 步骤 1：枚举经 arena 前缀扫描（值条目域同旧 globals.keys()
        // ——序不承载语义：bases 随后排序）。
        for k in interp.var_arena.root().keys_with_prefix(&var_prefix) {
            let base = match k.find('(') {
                Some(i) => k[..i].to_string(),
                None => k,
            };
            if !bases.contains(&base) {
                bases.push(base);
            }
        }
        bases.sort();
        let mut kept: Vec<String> = Vec::new();
        for base in bases {
            // C1 存活窗口泛化：本树有活的 ns-eval 体帧 → 全表存活至体
            // 退出（var-1.16/1.17 的声明变量 + U7/U8/U9/U10 的非声明
            // 变量同面——oracle 的体帧持 ns 表）。keep 记账（键列表）
            // 保持重建粒度（gen_namespace-41.3 钉形：重建后的同前缀新
            // 值不得被旧 keep 条目清掉）。
            if live_body {
                interp.ns.ns_eval_keep.push(base.clone());
                kept.push(base);
                continue;
            }
            // D1 步骤 4：valueless 非 ARRAY 条目 = 本步的 trace 注册宿
            // 主占位（旧形无 Var——基键枚举不见它，不发 unset 火）——
            // 随下方清扫回收。
            let trace_host_only = interp
                .var_arena
                .root()
                .get(&base)
                .is_some_and(|v| !v.has_value() && !v.is_array());
            if trace_host_only {
                continue;
            }
            // D1 步骤 4：快照先行——TraceSet 随 Var 摘除离场，unset 火
            // 从快照触发（记录在触发期间对 trace info 不可见——oracle
            // 钉形）。
            let (base_stamp, snap) = interp.take_trace_set(&base);
            // D1 步骤 1：基键 + 元素键经 global_remove 双删；数组位/
            // 计数经 global_unmark_array（arrays_env_only 按镜像集重算
            // ——与旧全等式逐字同）。
            // perf-lint:expect(PERF012, reason = "once-per-operation prefix construction")
            let elem_prefix = format!("{}(", base);
            let keys: Vec<String> = interp.var_arena.root().keys_with_prefix(&elem_prefix);
            for k in keys {
                interp.global_remove(&k);
            }
            interp.global_remove(&base);
            interp.global_unmark_array(&base);
            // Unset traces fire after the removal; a callback's read of the
            // var itself fails (undefined, 18.4's catch=1) and cannot
            // resurrect it, but the key stays resolvable for
            // `namespace which -variable` while its trace runs (tclsh
            // keeps the Var in the table but marked undefined).
            interp.var_nuke_pending.insert(base.clone());
            let _ = interp.fire_trace_snapshot(
                &base_stamp,
                // perf-lint:expect(PERF012, reason = "name qualification construction — once per lookup")
                &format!("::{}", base),
                None,
                "unset",
                snap.as_deref(),
                true,
            );
            interp.var_nuke_pending.remove(&base);
        }
        // Trace registrations and searches living under the tree die with
        // it.  D1 步骤 4：记录挂 Var——前缀下残留宿主（keeps 的值条目、
        // trace 注册占位）的 TraceSet 全数摘除（旧形 = stamp 前缀
        // retain，keeps 的记录同样离场）；纯占位条目连条目回收（旧形无
        // Var）。D1 步骤 3：搜索/戳键 = 宿主 VarRef——宿主名经表反查
        // （key_of；全局宿主），宿主已亡的条目一并清（死数组的搜索/
        // 戳不可达——垃圾；可达面与旧 G: 前缀扫描同域）。
        let sweep: Vec<String> = interp.var_arena.root().keys_with_prefix(&var_prefix);
        for k in sweep {
            let host_only = interp
                .var_arena
                .root()
                .get(k.as_ref())
                .is_some_and(|v| !v.has_value() && !v.is_array());
            let (_, snap) = interp.take_trace_set(k.as_ref());
            let _ = snap;
            if host_only {
                interp.global_forget_phantom(k.as_ref());
            }
        }
        let doomed: Vec<crate::interp::vararena::VarRef> = interp
            .array_searches
            .keys()
            .chain(interp.array_stamps.keys())
            .filter(|k| {
                let crate::interp::vararena::TableId::Array(h) = &k.table else {
                    return true;
                };
                match &h.table {
                    // 帧宿主不归 ns 树清扫（旧 G: 前缀扫描同样不匹配帧
                    // 键——随帧出清）。
                    crate::interp::vararena::TableId::Frame(_) => false,
                    crate::interp::vararena::TableId::Global(_) => {
                        match interp.array_search_host_name(k) {
                            Some(name) => name.starts_with(&var_prefix),
                            // 宿主已亡（代数不符）→ 弃（死数组的搜索/
                            // 戳不可达）。
                            None => true,
                        }
                    }
                    _ => true,
                }
            })
            .cloned()
            .collect();
        for k in doomed {
            interp.array_searches.remove(&k);
            interp.array_stamps.remove(&k);
        }

        // ── Command delete traces ──
        // When the deletion was initiated from OUTSIDE the tree the
        // namespace still resolves during the trace (`namespace which
        // -command` finds the command — 34.4); from inside, the commands
        // are already gone (`namespace which` is empty — 34.5).
        // 自删语境（inside）：记下**可复活命令名**（basic-15.3 钉形：
        // 体帧窗口内同名重建任一条即复活 ns——见 Interp.ns.ns_resurrect_cmds；
        // oracle n8：不同名新建只在体帧内可解析、随体消亡）。
        if inside && !interp.ns.ns_delete_busy {
            let mut dead_cmd_keys: Vec<String> = interp
                .cmd
                .entries
                .keys()
                .filter(|k| *k == &qualified || k.starts_with(&prefix))
                .cloned()
                .collect();
            dead_cmd_keys.sort();
            dead_cmd_keys.dedup();
            if !dead_cmd_keys.is_empty() {
                interp
                    .ns
                    .ns_resurrect_cmds
                    .insert(qualified.clone(), dead_cmd_keys.into_iter().collect());
            }
        }
        let mut dead_procs: Vec<String> = interp
            .cmd
            .proc_keys()
            .filter(|k| *k == &qualified || k.starts_with(&prefix))
            .cloned()
            .collect();
        dead_procs.sort();
        // perf-lint:expect(PERF004, reason = "shared ensemble/command registry values — per-entry Rc is the sharing design (never copied)")
        let dead_defs: Vec<crate::interp::Rc<crate::interp::ProcDef>> = dead_procs
            .iter()
            .filter_map(|k| interp.cmd.proc_get(k).cloned())
            .collect();
        if inside {
            interp
                .cmd
                .proc_retain(|k, _| k != &qualified && !k.starts_with(&prefix));
        }
        let saved_ns = Some(std::mem::replace(
            &mut interp.current_namespace,
            interp.ns_root,
        ));
        for key in &dead_procs {
            // tclsh fires a command's delete trace ONCE per command: consume
            // the registration before the callback runs, so a nested delete
            // inside the callback (`namespace-56.2`) cannot re-fire it.
            let scripts: Vec<(String, String)> = interp
                .debug
                .cmd_traces
                .get(key)
                .map(|v| {
                    v.iter()
                        .filter(|(ops, _, _)| ops.iter().any(|o| o == "delete"))
                        .map(|(_, s, ns)| (s.clone(), ns.clone()))
                        .collect()
                })
                .unwrap_or_default();
            interp.debug.cmd_traces.remove(key);
            interp.fire_cmd_traces_scripts(key, key, "", "delete", scripts);
        }
        // 别名/ensemble 同样是命令：命名空间 teardown 前按统一删除漏斗
        // 触发其 delete trace（56.6 的导入别名、55.2 的 ensemble）。
        {
            let mut traced: Vec<String> = interp
                .debug
                .cmd_traces
                .keys()
                .filter(|k| k.starts_with(&prefix) || *k == &qualified)
                .cloned()
                .collect();
            traced.sort();
            traced.dedup();
            for key in traced {
                if interp.cmd.proc_contains(&key) {
                    continue; // 已在上方 proc 循环消费
                }
                let scripts: Vec<(String, String)> = interp
                    .debug
                    .cmd_traces
                    .get(&key)
                    .map(|v| {
                        v.iter()
                            .filter(|(ops, _, _)| ops.iter().any(|o| o == "delete"))
                            .map(|(_, s, ns)| (s.clone(), ns.clone()))
                            .collect()
                    })
                    .unwrap_or_default();
                interp.debug.cmd_traces.remove(&key);
                if !scripts.is_empty() {
                    interp.fire_cmd_traces_scripts(&key, &key, "", "delete", scripts);
                }
            }
        }
        if let Some(ns) = saved_ns {
            interp.current_namespace = ns;
        }
        if !inside {
            interp
                .cmd
                .proc_retain(|k, _| k != &qualified && !k.starts_with(&prefix));
        }
        // 统一表序（§5 step-2）：ns 注销的序面 = 键摘链（子树各 ns 的
        // 序表条目随键清——与活性过滤同律，序表无墓碑）。
        for key in &dead_procs {
            interp.note_delete_command(key);
        }
        // After the delete traces fired, sweep their registrations for
        // commands that disappeared with the namespace (including
        // non-proc command keys that fire_cmd_traces never visits).
        interp
            .debug
            .exec_traces
            .retain(|k, _| k != &qualified && !k.starts_with(&prefix));
        interp
            .debug
            .cmd_traces
            .retain(|k, _| k != &qualified && !k.starts_with(&prefix));
        for def in &dead_defs {
            interp.purge_proc_artifacts(def);
        }

        // Remove namespace-scoped global variables (flat keys, no leading
        // ::), except the ones a live variable link keeps alive.
        // D1 步骤 1：retain 的 arena 等价（枚举 + 保留名单过滤 + 双删）。
        {
            let doomed: Vec<String> = interp
                .var_arena
                .root()
                .keys_with_prefix(&var_prefix)
                .into_iter()
                .filter(|k| !kept.iter().any(|b| b == k))
                .collect();
            for k in doomed {
                // TclTeardownNamespace 的 errorInfo/errorCode 保全：错误
                // 传播在途（teardown 由 delete trace/变量 trace 触发）时
                // 这对根变量不被删除——跨 interp 错误码仍可取
                // （namespace-8.7）。
                if (k == "errorCode" || k == "errorInfo")
                    && (interp.error_state.err_code_raised() || interp.error_state.info_is_some())
                {
                    continue;
                }
                interp.global_remove(&k);
            }
        }

        // Remove import aliases defined in, or pointing into, the tree.
        // 统一表序（§5 step-2）：retain 摘除的键同走注销漏斗。
        {
            let dead_aliases: Vec<String> = interp
                .cmd
                .alias_iter()
                .filter(|(alias, origin)| alias.starts_with(&prefix) || origin.starts_with(&prefix))
                .map(|(alias, _)| alias.clone())
                .collect();
            interp.cmd.alias_retain(|alias, origin| {
                !alias.starts_with(&prefix) && !origin.starts_with(&prefix)
            });
            for alias in dead_aliases {
                interp.note_delete_command(&alias);
            }
        }
        interp
            .ns
            .ns_unknown
            .retain(|k, _| k != &qualified && !k.starts_with(&prefix));
        // Ensembles registered in (or under) the tree; an ensemble whose
        // BACKING namespace goes away goes too.
        {
            let dead_ens: Vec<String> = interp
                .cmd
                .entries
                .iter()
                .filter_map(|(k, e)| e.as_ensemble().map(|d| (k, d)))
                .filter(|(k, def)| {
                    // retain 保留条件的补集（树内键 或 背靠 ns 已死）。
                    k.starts_with(&prefix)
                        || def.namespace == qualified
                        || def.namespace.starts_with(&prefix)
                })
                .map(|(k, _)| k.clone())
                .collect();
            interp.cmd.ensemble_retain(|k, def| {
                !k.starts_with(&prefix)
                    && def.namespace != qualified
                    && !def.namespace.starts_with(&prefix)
            });
            for k in dead_ens {
                interp.note_delete_command(&k);
            }
        }
        // Now the surviving namespaces' path lists drop the dead tree
        // (after every delete callback ran).
        for path in interp.ns.ns_command_path.values_mut() {
            path.retain(|p| p != &qualified && !p.starts_with(&prefix));
        }
        // The dying tree may have held a Tier1-named command — a coarse
        // sweep bump is cheaper than enumerating what just went away.
        interp.invalidate(InvalidationReason::Sweep);
        interp.invalidate(InvalidationReason::TableMutated);
        // Deferred nuke (outside delete): the entity tables go away now
        // that every delete trace has returned — children/enums stop
        // listing it and resolution paths lose the tree (tclsh unlinks the
        // child-table entry last, but its nuke queue also drains before
        // the next command; the observable boundary is identical).
        if !inside {
            interp
                .ns
                .namespaces
                .retain(|k, _| k != &qualified && !k.starts_with(&prefix));
            interp.ns.ns_dying.remove(&qualified);
        }
    }
    // Tcl 9.1 `Tcl_DeleteNamespace(::)` (`basic-10.1`): tearing down `::`
    // removes every command/proc/ensemble/alias/variable/child namespace,
    // leaving the interp empty (subsequent `set` raises
    // `invalid command name "set"`).
    if root_teardown {
        let all_ns: Vec<String> = interp.ns.namespaces.keys().cloned().collect();
        for k in all_ns {
            interp.bump_ns_epoch(&k);
        }
        // `::errorInfo`/`::errorCode` 是 tclsh 的跨 teardown 共享状态：
        // 删除全局命名空间不抹掉在途错误码（namespace-8.7）。
        let err_code = interp.global_get("errorCode").cloned();
        let err_info = interp.global_get("errorInfo").cloned();
        interp.ns.namespaces.retain(|k, _| k == "::");
        if let Some(root) = interp.ns.namespaces.get_mut("::") {
            root.export_patterns.clear();
            root.variables.clear();
        }
        interp.cmd.entries.clear();
        interp.aliases.clear();
        interp.sub.cross_aliases.clear();
        interp.var_arena.root_mut().reset();
        if let Some(v) = err_code {
            interp.global_insert("errorCode".to_string(), v);
        }
        if let Some(v) = err_info {
            interp.global_insert("errorInfo".to_string(), v);
        }
        interp.clear_compile_caches();
        interp.invalidate(InvalidationReason::TableMutated);
        interp.invalidate(InvalidationReason::Sweep);
    }
    Ok(Value::empty())
}

/// Self-delete resurrection (Tcl bug 24d7f1a695): the active body
/// re-created a vanished command name while the namespace was in its
/// deferred-delete window; perform the queued teardown now (inside-delete
/// semantics) so `ensure_namespace` can create the fresh empty namespace.
pub(crate) fn resurrect_deferred_namespace(interp: &mut Interp, qualified: &str) {
    interp.ns.ns_dying.remove(qualified);
    interp.ns.ns_deferred_delete.retain(|n| n != qualified);
    let was_inside = interp.ns.ns_deferred_inside.remove(qualified);
    if interp.ns.namespaces.contains_key(qualified) {
        let saved_inside_name = std::mem::replace(
            &mut interp.ns.ns_force_inside_name,
            if was_inside {
                Some(qualified.to_string())
            } else {
                None
            },
        );
        interp.ns.ns_delete_busy = true;
        interp.ns.ns_force_teardown = true;
        let cmd = [
            Value::from_str("namespace"),
            Value::from_str("delete"),
            Value::from_str(qualified),
        ];
        let _ = finish_deferred_ns_delete(interp, &cmd);
        interp.ns.ns_force_teardown = false;
        interp.ns.ns_delete_busy = false;
        interp.ns.ns_force_inside_name = saved_inside_name;
    }
    interp.ns.ns_resurrect_cmds.remove(qualified);
}

/// Re-run the normal delete path for a deferred namespace whose active
/// frames have exited (callback from Interp::finish_deferred_ns_deletes).
pub(crate) fn finish_deferred_ns_delete(interp: &mut Interp, cmd: &[Value]) -> Result<Value> {
    ns_delete(interp, cmd)
}

/// `namespace exists name`
fn ns_exists(interp: &Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 3 {
        return Err(Error::wrong_args_with_usage(
            "namespace exists",
            3,
            args.len(),
            "name",
        ));
    }
    let qualified = qualify(
        interp.syms.borrow().get(interp.current_namespace),
        args[2].as_str(),
    );
    // NS_DYING reads as gone (GetNamespaceFromObj checks the flag) even
    // while the entity is still on the teardown path.
    Ok(Value::from_bool(
        interp.ns_exists(&qualified) && !interp.ns.ns_dying.contains(&qualified),
    ))
}

/// Validate that a named namespace exists, returning its qualified name.
///
/// tclsh distinguishes absolute names (bare `namespace "::x" not found`)
/// from relative ones (`namespace "x" not found in "::y"`).
fn require_ns(interp: &Interp, raw: &str) -> Result<String> {
    let qualified = qualify(interp.syms.borrow().get(interp.current_namespace), raw);
    // A dying namespace rejects new argument-resolution the same way a
    // missing one does (GetNamespaceFromObj's NS_DYING check) — only
    // command/var *lookups through* the tree keep working during teardown.
    if interp.ns_exists(&qualified) && !interp.ns.ns_dying.contains(&qualified) {
        return Ok(qualified);
    }
    if raw.starts_with("::") {
        Err(Error::runtime(
            format!("namespace \"{}\" not found", raw),
            ErrorCode::NotFound,
        ))
    } else {
        Err(Error::runtime(
            format!(
                "namespace \"{}\" not found in \"{}\"",
                raw,
                interp.syms.borrow().get(interp.current_namespace)
            ),
            ErrorCode::NotFound,
        ))
    }
}

/// `namespace parent ?name?` — the parent of `::` is the empty string
/// (not an error; tclsh 8.6.17).
fn ns_parent(interp: &Interp, args: &[Value]) -> Result<Value> {
    if args.len() > 3 {
        return Err(Error::wrong_args_with_usage(
            "namespace parent",
            3,
            args.len(),
            "?name?",
        ));
    }
    let ns = if args.len() == 3 {
        require_ns(interp, args[2].as_str())?
    } else {
        interp
            .syms
            .borrow()
            .get(interp.current_namespace)
            .to_string()
    };
    if ns == "::" {
        return Ok(Value::empty());
    }
    Ok(Value::from_str(&parent_ns(&ns)))
}

/// `namespace children ?name? ?pattern?`
///
/// The pattern matches the child's *simple name* (tclsh: `namespace
/// children foo b*` lists foo's children whose tail starts with b).
fn ns_children(interp: &Interp, args: &[Value]) -> Result<Value> {
    if args.len() > 4 {
        return Err(Error::wrong_args_with_usage(
            "namespace children",
            4,
            args.len(),
            "?name? ?pattern?",
        ));
    }
    let ns = if args.len() >= 3 {
        require_ns(interp, args[2].as_str())?
    } else {
        interp
            .syms
            .borrow()
            .get(interp.current_namespace)
            .to_string()
    };
    let pattern = if args.len() >= 4 {
        Some(args[3].as_str())
    } else {
        None
    };

    let prefix = if ns == "::" {
        "::".to_string()
    } else {
        format!("{}::", ns)
    };
    // tclsh matches a pattern containing `::` against the fully qualified
    // child name; a tail-only pattern (no separators) matches the tail.
    let matches = |full: &str, tail: &str| {
        pattern
            .map(|p| {
                if p.contains("::") {
                    crate::interp::glob_match(p, full)
                } else {
                    crate::interp::glob_match(p, tail)
                }
            })
            .unwrap_or(true)
    };
    // tclsh walks the parent namespace's child TABLE (Tcl hash order,
    // keyed by the child's **tail** name — the same per-table tail hashing
    // as `info commands`); replay the creation log filtered to direct
    // children, hashing tails.
    let live = |key: &str| -> bool {
        key != ns.as_str()
            && key
                .strip_prefix(prefix.as_str())
                .map(|tail| !tail.contains("::"))
                .unwrap_or(false)
            && interp.ns.namespaces.contains_key(key)
    };
    let mut seen: crate::interp::varmap::FxHashedMap<&str, usize> =
        crate::interp::varmap::FxHashedMap::default();
    for (i, k) in interp.ns.ns_order.iter().enumerate() {
        if live(k) {
            seen.insert(k.as_str(), i);
        }
    }
    // The live children's names in their namespace, in the order the
    // namespaces came.
    let mut tails: Vec<&str> = interp
        .ns
        .ns_order
        .iter()
        .enumerate()
        .filter(|(i, k)| seen.get(k.as_str()) == Some(i))
        .map(|(_, k)| k.strip_prefix(prefix.as_str()).unwrap_or(k))
        .collect();
    if ns == "::oo" {
        // ::oo 子表本体（ARCH-TODO B1 止血：原事件史重放——单日志
        // 插删交错 + 原位摘链语义，由增量维护的 TclTableOwned 直接
        // 承载；dd1 destroy 快照/oo4 x2 钉形由 tclhash 机制共享兜底）。
        // 表迭代即真实表，无前缀拼排。
        let ordered = crate::interp::object_system::oo_namespace_children_keys(interp);
        let children: Vec<Value> = ordered
            .into_iter()
            .filter(|tail| matches(&format!("{}{}", prefix, tail), tail))
            .map(|tail| Value::from_str(&format!("{}{}", prefix, tail)))
            .collect();
        return Ok(Value::from_list(&children));
    } else if crate::interp::object_system::ns_has_delegate_child(interp, &ns) {
        let del_parent = format!("{}:: oo ", ns);
        if !seen.contains_key(del_parent.as_str()) {
            tails.push(" oo ");
        }
    }
    let children: Vec<Value> = crate::interp::tclhash::tcl_order(tails.iter().copied())
        .into_iter()
        .filter(|tail| matches(&format!("{}{}", prefix, tail), tail))
        .map(|tail| Value::from_str(&format!("{}{}", prefix, tail)))
        .collect();
    Ok(Value::from_list(&children))
}

/// `namespace qualifiers string` — everything before the final colon run.
fn ns_qualifiers(args: &[Value]) -> Result<Value> {
    if args.len() != 3 {
        return Err(Error::wrong_args_with_usage(
            "namespace qualifiers",
            3,
            args.len(),
            "string",
        ));
    }
    Ok(Value::from_str(split_colon_pair(args[2].as_str()).0))
}

/// `namespace tail`/`qualifiers` 命令层的分段：tclsh 的分隔符是
/// **冒号串（≥2 个）**——单 `:` 是名字字符（trv_p11 钉形：
/// `namespace tail a:b` → `a:b`、`a:::` → 空 + `a`）。变量/命令解析
/// 面的分段沿用 [`split_colon_run`]，不在此收口。
fn split_colon_pair(name: &str) -> (&str, &str) {
    let bytes = name.as_bytes();
    let mut i = name.len();
    while i >= 2 && !(bytes[i - 1] == b':' && bytes[i - 2] == b':') {
        i -= 1;
    }
    if i < 2 {
        return ("", name);
    }
    let mut s = i - 2;
    while s > 0 && bytes[s - 1] == b':' {
        s -= 1;
    }
    (&name[..s], &name[i..])
}

/// `namespace tail string` — everything after the final colon run.
fn ns_tail(args: &[Value]) -> Result<Value> {
    if args.len() != 3 {
        return Err(Error::wrong_args_with_usage(
            "namespace tail",
            3,
            args.len(),
            "string",
        ));
    }
    Ok(Value::from_str(split_colon_pair(args[2].as_str()).1))
}

/// `namespace which ?-command|-variable? name`
fn ns_which(interp: &Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 3 || args.len() > 4 {
        return Err(Error::wrong_args_with_usage(
            "namespace which",
            3,
            args.len(),
            "?-command? ?-variable? name",
        ));
    }

    let (kind, name) = if args.len() == 4 {
        let flag = args[2].as_str();
        // Option prefix resolution (Tcl_GetIndexFromObj): `-var` uniquely
        // selects `-variable`.
        let matches: Vec<&str> = ["-command", "-variable"]
            .into_iter()
            .filter(|o| !flag.is_empty() && o.starts_with(flag))
            .collect();
        match matches.as_slice() {
            [one] => (
                if *one == "-command" {
                    "command"
                } else {
                    "variable"
                },
                args[3].as_str(),
            ),
            _ => {
                return Err(Error::wrong_args_with_usage(
                    "namespace which",
                    3,
                    args.len(),
                    "?-command? ?-variable? name",
                ))
            }
        }
    } else {
        ("command", args[2].as_str()) // default is -command
    };

    let qualified = qualify(interp.syms.borrow().get(interp.current_namespace), name);

    match kind {
        "command" => {
            // 公共核单源（ARCH-TODO §5 step-2，2026-12-06）：which 委托
            // [`lookup_command_key`]（= [`resolve_command_common`] 的
            // ::-限定显示契约）——臂序 当前 ns → path → 全局双形 → 相
            // 对限定 → abs-single。oracle 钉形（本批补口，矩阵探针第
            // 10/11 段）：which 尊重 namespace path（`::wz::p`）、::
            // 字面键裸名（`::ghist`）双返 ::形——旧手拼臂序缺 path 臂
            // 与 :: 形臂。
            if let Some(key) = lookup_command_key(interp, name) {
                Ok(Value::from_str(&key))
            } else if crate::interp::object_system::has_virtual_my_owner(interp, &qualified)
                || crate::interp::object_system::has_virtual_myclass_owner(interp, &qualified)
            {
                // Virtual lazy `::oo::ObjN::my` / `::oo::ObjN::myclass`.
                Ok(Value::from_str(&qualified))
            } else if !name.contains("::")
                && matches!(name, "self" | "next" | "nextto" | "classvariable")
                && crate::interp::object_system::is_object_ns(
                    interp,
                    interp.syms.borrow().get(interp.current_namespace),
                )
            {
                // `::oo::Helpers` path for object namespaces (oo4 p12/p13):
                // unqualified `self`/`next`/`nextto`/`classvariable` inside an
                // object ns resolve to `::oo::Helpers::<name>`; explicit
                // `::oo::ObjN::self` does not exist (falls through to empty).
                let helper = format!("::oo::Helpers::{}", name);
                if interp.cmd.builtin_contains(&helper) || interp.cmd.proc_contains(&helper) {
                    Ok(Value::from_str(&helper))
                } else {
                    Ok(Value::empty())
                }
            } else {
                Ok(Value::empty())
            }
        }
        "variable" => {
            // 变量面的 tclsh 分段键（trv_p11 ①）：相对 `:` 在当前 ns 的
            // 名字就是 `:`——键 `tnv:::`、命中打印 `::tnv:::`（fullName
            // + 名字，**无归一化**——tclsh 的 which 打印与解析本就
            // 不闭环）；绝对 `::tnv:::` 查的是 tnv 的**空名**变量（键
            // `tnv::`，split_global 同一分段）。
            let key = if name.starts_with("::") {
                let rest = name.trim_start_matches(':');
                let (q, t) = split_ns_tail(rest);
                join_var_key(q, t)
            } else if name.contains("::") {
                let (q, t) = split_ns_tail(name);
                let ns_path = if q.is_empty() {
                    interp
                        .syms
                        .borrow()
                        .get(interp.current_namespace)
                        .to_string()
                } else {
                    qualify(interp.syms.borrow().get(interp.current_namespace), q)
                };
                let base = ns_path.strip_prefix("::").unwrap_or(&ns_path);
                if base.is_empty() {
                    t.to_string()
                } else {
                    format!("{}::{}", base, t)
                }
            } else if interp.syms.borrow().get(interp.current_namespace) == "::" {
                name.to_string()
            } else {
                format!(
                    "{}::{}",
                    &interp.syms.borrow().get(interp.current_namespace)[2..],
                    name
                )
            };
            let declared = interp
                .ns.namespaces
                .get(interp.syms.borrow().get(interp.current_namespace))
                .map(|info| info.variables.contains(&key))
                .unwrap_or(false)
                || {
                    let key_ns = if key.contains("::") {
                        match key.rfind("::") {
                            Some(pos) => format!("::{}", &key[..pos]),
                            None => "::".to_string(),
                        }
                    } else {
                        "::".to_string()
                    };
                    interp
                        .ns.namespaces
                        .get(&key_ns)
                        .map(|info| info.variables.contains(&key))
                        .unwrap_or(false)
                }
                || interp.frames.last().is_some_and(|f| {
                    f.upvars.values().any(|link| {
                        matches!(link, crate::interp::UpvarLink::Global(t) if interp.syms.borrow().get(*t) == key.as_str())
                    })
                });
            // D1 步骤 1：读经 arena。C1 链接 Var 化：在席判定含链接条
            // 目与 phantom（`variable` 声明/别名 Var——oracle 的 Var 在
            // 表即报，V1-V5/U13 钉形）。绝对名的声明检查按**键宿主 ns**
            // （V4：which 在体外——当前 ns 不是键宿主）。
            if interp.var_arena.root().contains(&key)
                || interp.var_nuke_pending.contains(&key)
                || declared
            {
                Ok(Value::from_str(&format!("::{}", key)))
            } else {
                // No unqualified global fallback: `namespace which -variable`
                // reports only the current namespace's (or explicitly
                // qualified) variable table entry.
                Ok(Value::empty())
            }
        }
        _ => unreachable!(),
    }
}

/// `namespace origin name` — follow the import-alias chain to the original
/// command.  Builtins report their `::`-qualified name; unknown commands
/// raise `invalid command name "..."`.
fn ns_origin(interp: &Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 3 {
        return Err(Error::wrong_args_with_usage(
            "namespace origin",
            3,
            args.len(),
            "name",
        ));
    }
    match origin_of(interp, args[2].as_str()) {
        Some(full) => Ok(Value::from_str(&full)),
        None => Err(Error::invalid_command(args[2].as_str())),
    }
}

/// `namespace code arg` — build `::namespace inscope <ns> <arg>` as a
/// proper Tcl list (multi-word args get braced by the list formatting).
fn ns_code(interp: &Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 3 {
        return Err(Error::wrong_args_with_usage(
            "namespace code",
            3,
            args.len(),
            "arg",
        ));
    }
    // An already-scoped value passes through unchanged — deliberately
    // unforgiving, only [::namespace code]'s own output style qualifies
    // (tclsh bug 3202171).
    let arg = args[2].as_str();
    if arg.starts_with("::namespace inscope ") && arg.len() > 20 {
        return Ok(args[2].clone());
    }
    Ok(Value::from_list(&[
        Value::from_str("::namespace"),
        Value::from_str("inscope"),
        Value::from_str(interp.syms.borrow().get(interp.current_namespace)),
        args[2].clone(),
    ]))
}

/// `namespace export ?-clear? ?pattern ...?` — patterns must not contain
/// `::`.  With no patterns, returns the current export list.
fn ns_export(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let ns = interp.current_namespace.clone();
    let mut clear = false;
    let mut given: Vec<String> = Vec::new();
    let mut i = 2;
    if i < args.len() && args[i].as_str() == "-clear" {
        clear = true;
        i += 1;
    }
    for arg in &args[i..] {
        let pat = arg.as_str();
        if pat.contains("::") {
            return Err(Error::runtime(
                format!(
                    "invalid export pattern \"{}\": pattern can't specify a namespace",
                    pat
                ),
                ErrorCode::InvalidOp,
            ));
        }
        given.push(pat.to_string());
    }

    let ns_owned = interp.syms.borrow().get(ns).to_string();
    ensure_namespace(interp, &ns_owned);
    let info = interp.ns.namespaces.get_mut(&ns_owned).unwrap();
    if clear {
        info.export_patterns.clear();
    }
    if given.is_empty() {
        // No patterns: report the current list, uniq'ed in first-seen
        // order (tclsh `namespace export` with no args).
        let mut seen = std::collections::HashSet::new();
        let uniq: Vec<Value> = info
            .export_patterns
            .iter()
            .filter(|s| seen.insert(s.as_str()))
            .map(|s| Value::from_str(s))
            .collect();
        return Ok(Value::from_list(&uniq));
    }
    info.export_patterns.extend(given);
    Ok(Value::empty())
}

/// `namespace import ?-force? ?pattern ...?`
///
/// Only commands listed in the source namespace's export table are
/// imported.  Imported commands are recorded as aliases whose body always
/// dispatches to the origin (visible after `proc` redefinition).
fn ns_import(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let mut i = 2;
    let mut force = false;
    if i < args.len() && args[i].as_str() == "-force" {
        force = true;
        i += 1;
    }
    let cur = interp.current_namespace.clone();

    // Bare `namespace import` lists this namespace's imported commands
    // (namespace-old-9.5); with `-force` but no patterns it is a no-op
    // returning the empty string (tclsh).
    if i >= args.len() {
        if force {
            return Ok(Value::empty());
        }
        let prefix = ns_child_prefix(interp.syms.borrow().get(cur));
        let mut names: Vec<String> = interp
            .cmd
            .alias_keys()
            .filter_map(|k| k.strip_prefix(prefix.as_str()))
            .filter(|r| !r.contains("::"))
            .map(|s| s.to_string())
            .collect();
        names.sort();
        return Ok(Value::from_list(
            &names.iter().map(|s| Value::from_str(s)).collect::<Vec<_>>(),
        ));
    }

    for pat in &args[i..] {
        let p = pat.as_str();
        // Tcl NamespaceImportCmd invokes ::auto_import first so autoload
        // indexes can create the source namespace / commands.
        if interp.cmd.is_live("::auto_import") {
            let call = [Value::from_str("auto_import"), Value::from_str(p)];
            interp.dispatch_values(&call)?;
        }
        if p.is_empty() {
            crate::interp::commands::list::set_error_code(interp, ec::TCL_IMPORT_EMPTY);
            return Err(Error::runtime(
                "empty import pattern".to_string(),
                ErrorCode::InvalidOp,
            ));
        }
        let qualified = qualify(interp.syms.borrow().get(cur), p);
        // 无限定 pattern（oracle 钉形 2026-12-05，A2 实测三）：`namespace
        // import p` = "no namespace specified in import pattern "p""——
        // Tcl 要求 import pattern 带命名空间限定，先于一切 src 解析
        //（rtcl 曾误 qualify 到当前 ns 落自导入错形）。
        // X13/timer-10.1（oracle 钉形 2026-12-07）：`::puts` 形 = 全局
        // 限定（前导 :: = 根 ns 限定符，非"无限定"）——tclsh 接受全局
        // 命令导入（timer.test 10.1 的跨 interp 导出/import 链根）。
        // 无限定判定 = 不含任何冒号。
        if !p.contains(':') {
            crate::interp::commands::list::set_error_code(interp, ec::TCL_IMPORT_ORIGIN);
            return Err(Error::runtime(
                format!("no namespace specified in import pattern \"{}\"", p),
                ErrorCode::InvalidOp,
            ));
        }
        let src = {
            let q = ns_qualifiers_str(&qualified);
            if q.is_empty() {
                "::".to_string()
            } else {
                q.to_string()
            }
        };
        // Tail comes from the pattern AS TYPED: `::e1::` has an empty tail
        // (imports nothing, silently) even though it resolves to `::e1`.
        let tail = ns_tail_str(p).to_string();

        if !interp.ns_exists(&src) {
            crate::interp::commands::list::set_error_code(interp, &ec::lookup_namespace(&p));
            return Err(Error::runtime(
                format!("unknown namespace in import pattern \"{}\"", p),
                ErrorCode::NotFound,
            ));
        }
        if src == interp.syms.borrow().get(cur) {
            // 9.1 实测：自导入恒错——`-force` 也不例外（nsimp/nsi3 钉形；
            // 8.6 的 force no-op 口径作废）。先于命令存在性检查
            //（`::nosuchcmd` 也报 SELF）。
            let simple = ns_tail_str(&src).to_string();
            crate::interp::commands::list::set_error_code(interp, ec::TCL_IMPORT_SELF);
            return Err(Error::runtime(
                format!(
                    "import pattern \"{}\" tries to import from namespace \"{}\" into itself",
                    p, simple
                ),
                ErrorCode::InvalidOp,
            ));
        }

        let exports = interp
            .ns
            .namespaces
            .get(&src)
            .map(|info| info.export_patterns.clone())
            .unwrap_or_default();
        let _prefix = ns_child_prefix(&src);
        // Candidates: the source's own procs plus its imported aliases —
        // an imported command re-exported by the source (`namespace
        // export *`) is imported as a NEW alias on the ultimate origin
        // (tclsh 8.6.17 namespace-22.1 chain).  Ensemble commands import
        // too (48.1: `namespace import foo::bar` where bar is an ensemble).
        // A4 收敛（ARCH-TODO §5 step-2，2026-12-06）：候选集 = 统一命令
        // 表的源 ns 序表（每 ns 一张——尾名即该 ns 全部在册命令），旧
        // 四表 keys().cloned() 拼集退役。键形律：序表存尾名，全键按
        // 限定形重构后在四表确认在席（裸形残键——coro resume 的
        // trim 键——取其实际存储形为导入原点）；不通则非候选（与旧
        // strip_prefix 过滤同律——裸带 :: 键非任何 ns 候选）。
        // X13/timer-10.1 调试：候选清单现场
        if std::env::var_os("RTCL_X13_DBG").is_some() {
            eprintln!(
                "X12DBG import src={} tail={} exports={:?} tails-has={}",
                src,
                tail,
                exports,
                interp.cmd.order_tails(&src).iter().any(|r| r == &tail)
            );
        }
        let matching: Vec<(String, String)> = interp
            .cmd
            .order_tails(&src)
            .into_iter()
            .filter(|rest| {
                !rest.contains("::")
                    && crate::interp::glob_match(&tail, rest)
                    && exports.iter().any(|e| crate::interp::glob_match(e, rest))
            })
            .filter_map(|rest| {
                // X12 fq 拼接（src="::" 形防双冒号）：src 已以 :: 收尾
                // 时直接续 tail（"::::after" 形 stored 双 miss → 静默
                // 不绑——timer-10.1 钉形根因）。
                let fq = if src.ends_with(':') {
                    format!("{}{}", src, rest)
                } else {
                    format!("{}::{}", src, rest)
                };
                let stored = |k: &str| interp.cmd.entries.contains_key(k);
                if std::env::var_os("RTCL_X13_DBG").is_some() {
                    eprintln!(
                        "X12DBG cand rest={} fq={} stored-fq={} stored-bare={}",
                        rest,
                        fq,
                        stored(&fq),
                        stored(fq.strip_prefix("::").unwrap_or(&fq))
                    );
                }
                if stored(&fq) {
                    Some((rest.to_string(), fq))
                } else {
                    let bare = fq.strip_prefix("::").unwrap_or(&fq).to_string();
                    stored(&bare).then(|| (rest.to_string(), bare))
                }
            })
            .collect();

        // First pass: classify each candidate without mutating — tclsh
        // reports the first conflict before binding anything, so a failed
        // import leaves no partial aliases behind (namespace-old-9.15:
        // `can't import command "cmd1": already exists` imports no cmd2).
        let mut binds: Vec<(String, String)> = Vec::new();
        let mut removes: Vec<String> = Vec::new();
        let mut conflict: Option<String> = None;
        for (short_name, full_name) in &matching {
            let target = qualify(interp.syms.borrow().get(cur), short_name);
            // Importing a command whose alias chain already reaches the
            // target name would close a loop (tclsh TCL IMPORT LOOP).
            let target_norm = target.trim_start_matches("::");
            let mut node = full_name.clone();
            for _ in 0..64 {
                if node.trim_start_matches("::") == target_norm {
                    crate::interp::commands::list::set_error_code(interp, ec::TCL_IMPORT_LOOP);
                    return Err(Error::runtime(
                        format!(
                            "import pattern \"{}\" would create a loop containing command \"{}\"",
                            p, target
                        ),
                        ErrorCode::InvalidOp,
                    ));
                }
                match interp.cmd.alias_get(&node) {
                    Some(next) => node = next.to_string(),
                    None => break,
                }
            }
            if let Some(existing) = interp.cmd.alias_get(&target) {
                if existing == full_name {
                    continue; // re-import of the same origin: silent
                }
                if !force {
                    conflict = Some(short_name.clone());
                    break;
                }
                removes.push(target.clone());
                binds.push((target, full_name.clone()));
                continue;
            }
            // An existing command of that name in the target namespace
            // conflicts.  Procs defined at global scope are keyed by their
            // as-typed name ("cmd1", not "::cmd1").
            let at_global = interp.syms.borrow().get(cur) == "::";
            let bare = target.trim_start_matches("::").to_string();
            let proc_hit =
                interp.cmd.proc_contains(&target) || (at_global && interp.cmd.proc_contains(&bare));
            let ens_hit = interp.cmd.ensemble_contains(&target)
                || (at_global && interp.cmd.ensemble_contains(&bare));
            // Importing over a builtin conflicts too (unknown is not a
            // command tclsh has pre-defined, so it never conflicts).
            let builtin_hit = at_global && bare != "unknown" && interp.cmd.builtin_contains(&bare);
            if proc_hit || ens_hit || builtin_hit {
                if !force {
                    conflict = Some(short_name.clone());
                    break;
                }
                // -force replaces the existing binding.  Replacing a proc
                // (or ensemble) deletes it — and aliases re-imported from
                // it; builtin replacements keep the builtin registered
                // (dispatch finds builtins first; no corpus case imports
                // over one).
                removes.push(target.clone());
                if at_global && bare != target {
                    removes.push(bare.clone());
                }
                binds.push((target, full_name.clone()));
                continue;
            }
            binds.push((target, full_name.clone()));
        }
        if let Some(name) = conflict {
            return Err(Error::runtime(
                format!("can't import command \"{}\": already exists", name),
                ErrorCode::InvalidOp,
            ));
        }
        for key in removes {
            interp.invalidate(InvalidationReason::Tier1LeafRenamed { key: &key });
            if let Some(def) = interp.cmd.proc_remove(&key) {
                interp.purge_proc_artifacts(&def);
            }
            interp.cmd.ensemble_remove(&key);
            move_alias_origins(interp, &key, "");
            interp.note_delete_command(&key);
        }
        for (target, full_name) in binds {
            if std::env::var_os("RTCL_X12_DBG").is_some() {
                eprintln!("X12DBG bind target={} full={}", target, full_name);
            }
            interp.invalidate(InvalidationReason::Tier1LeafRenamed { key: &target });
            if interp.cmd.alias_insert(target.clone(), full_name).is_none() {
                interp.note_new_command(&target);
            }
        }
        interp.invalidate(InvalidationReason::TableMutated);
    }

    Ok(Value::empty())
}

/// `namespace forget ?pattern ...?` — remove imports in the *current*
/// namespace whose origin matches each pattern.
fn ns_forget(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let cur = interp.current_namespace.clone();
    for pat in &args[2..] {
        let p = pat.as_str();
        // A simple pattern (no namespace separators) selects imported
        // commands by their *local* name in this namespace (tclsh
        // Tcl_ForgetImport); a qualified pattern selects by origin.
        if !p.contains("::") {
            let prefix = ns_child_prefix(interp.syms.borrow().get(cur));
            let doomed: Vec<String> = interp
                .cmd
                .alias_iter()
                .filter(|(alias, _)| {
                    alias
                        .strip_prefix(prefix.as_str())
                        .filter(|tail| !tail.contains("::"))
                        .is_some_and(|tail| crate::interp::glob_match(p, tail))
                })
                .map(|(alias, _)| alias.clone())
                .collect();
            for alias in doomed {
                interp.cmd_mutate(&alias, "")?;
            }
            interp.invalidate(InvalidationReason::Sweep);
            interp.invalidate(InvalidationReason::TableMutated);
            continue;
        }
        let qualified = qualify(interp.syms.borrow().get(cur), p);
        let src = {
            let q = ns_qualifiers_str(&qualified);
            if q.is_empty() {
                "::".to_string()
            } else {
                q.to_string()
            }
        };
        let tail = ns_tail_str(p).to_string();
        if !interp.ns_exists(&src) {
            return Err(Error::runtime(
                format!("unknown namespace in namespace forget pattern \"{}\"", p),
                ErrorCode::NotFound,
            ));
        }
        let src_prefix = ns_child_prefix(&src);
        // 统一表序（§5 step-2）：forget 摘除的别名同走注销漏斗。
        let doomed: Vec<String> = interp
            .cmd
            .alias_iter()
            .filter(|(alias, origin)| {
                let alias_ns = ns_qualifiers_str(alias);
                let in_cur = if interp.syms.borrow().get(cur) == "::" {
                    alias_ns.is_empty()
                } else {
                    alias_ns == interp.syms.borrow().get(cur)
                };
                // Tcl matches the *original* command and the *first link*
                // of an import chain — not intermediate links
                // (`forget ::link::cmd` keeps a my<-link2<-link<-origin
                // import; `forget ::origin::cmd` removes it).
                let matched = |k: &str| {
                    k.strip_prefix(&src_prefix)
                        .filter(|rest| {
                            !rest.contains("::") && crate::interp::glob_match(&tail, rest)
                        })
                        .is_some()
                };
                let from_src = matched(origin.as_str())
                    || origin_of(interp, alias).is_some_and(|full| matched(&full));
                in_cur && from_src
            })
            .map(|(alias, _)| alias.clone())
            .collect();
        // X4：别名摘除逐条走 cmd_mutate 单咽喉（unlink + tier1 失效 +
        // 世代老化 + 序摘链——别名命令随 forget 离表，解析缓存同律老
        // 化；尾部粗粒度 sweep + 世代老化保留为面级护栏）。旧 retain
        // 面被逐条摘除吸收——retain 先摘条目会让 cmd_mutate 对缺失键
        // 早退、注销漏斗漏钩（order_pins 钉形抓出）。
        for alias in doomed {
            interp.cmd_mutate(&alias, "")?;
        }
        interp.invalidate(InvalidationReason::Sweep);
        interp.invalidate(InvalidationReason::TableMutated);
    }
    Ok(Value::empty())
}

/// `namespace inscope name arg ?arg...?` — the namespace must already
/// exist.  With a single `arg` tclsh evaluates it verbatim as a script;
/// with several, each *extra* argument becomes one word of the script
/// (a `{}` extra argument stays one empty word: `inscope ns cb a {} b`
/// calls `cb` with 3 args; `{a b}` stays one word).
fn ns_inscope(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 4 {
        return Err(Error::wrong_args_with_usage(
            "namespace inscope",
            4,
            args.len(),
            "name arg ?arg...?",
        ));
    }
    require_ns(interp, args[2].as_str())?;
    let mut script = args[3].as_str().to_string();
    for a in &args[4..] {
        script.push(' ');
        script.push_str(Value::from_list(core::slice::from_ref(a)).as_str());
    }
    let sub = [
        args[0].clone(),
        args[1].clone(),
        args[2].clone(),
        Value::from_str(&script),
    ];
    ns_eval(interp, &sub)
}

/// `namespace path ?pathList?` — per-namespace command-resolution path.
/// Getter returns the stored list; setter validates each entry via
/// require_ns (tclsh: `namespace "::nosuchns" not found`) and stores
/// qualified entries in order.  Resolution walks it in
/// lookup_command_key after the parent chain misses.
fn ns_path(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() > 3 {
        return Err(Error::wrong_args_with_usage(
            "namespace path",
            2,
            args.len(),
            "?pathList?",
        ));
    }
    let cur = interp
        .syms
        .borrow()
        .get(interp.current_namespace)
        .to_string();
    if args.len() == 2 {
        let path = interp
            .ns
            .ns_command_path
            .get(&cur)
            .map(|v| v.join(" "))
            .unwrap_or_default();
        return Ok(Value::from_str(&path));
    }
    // Setter: parse as a list, qualify + validate each entry, store.
    let entries = crate::value::parse_list_full(args[2].as_str()).map_err(|e| {
        crate::interp::commands::list::set_error_code(interp, e.code);
        crate::interp::commands::list::tcl_err(e.message)
    })?;
    let mut path = Vec::with_capacity(entries.len());
    for e in &entries {
        path.push(require_ns(interp, e.as_str())?);
    }
    interp.ns.ns_command_path.insert(cur, path);
    interp.invalidate(InvalidationReason::TableMutated);
    // The compile-time mathop fold set resolves through the namespace
    // path; changing the path invalidates cached units/proc bodies.
    interp.invalidate(InvalidationReason::Sweep);
    Ok(Value::empty())
}

/// `namespace unknown ?script?` — per-namespace unknown-command handler.
/// Reading returns the namespace's own handler ("" when unset); the global
/// namespace reports the default `::unknown`.
fn ns_unknown(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() > 3 {
        return Err(Error::wrong_args_with_usage(
            "namespace unknown",
            3,
            args.len(),
            "?script?",
        ));
    }
    let cur = interp.current_namespace.clone();
    if args.len() == 3 {
        // The handler is a command prefix list; malformed list syntax
        // fails without replacing the current handler (namespace-52.12).
        if let Err(e) = crate::value::parse_list_full(args[2].as_str()) {
            crate::interp::commands::list::set_error_code(interp, e.code);
            return Err(crate::interp::commands::list::tcl_err(e.message));
        }
        let script = args[2].as_str().to_string();
        interp
            .ns
            .ns_unknown
            .insert(interp.syms.borrow().get(cur).to_string(), script);
        return Ok(args[2].clone());
    }
    if let Some(h) = interp.ns.ns_unknown.get(interp.syms.borrow().get(cur)) {
        return Ok(Value::from_str(h));
    }
    if interp.syms.borrow().get(cur) == "::" {
        return Ok(Value::from_str("::unknown"));
    }
    Ok(Value::empty())
}

/// `namespace upvar ns ?otherVar myVar ...?`
fn ns_upvar(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 3 || !(args.len() - 3).is_multiple_of(2) {
        return Err(Error::wrong_args_with_usage(
            "namespace upvar",
            3,
            args.len(),
            "ns ?otherVar myVar ...?",
        ));
    }
    let nsq = require_ns(interp, args[2].as_str())?;
    let mut i = 3;
    while i + 1 < args.len() {
        let other = args[i].as_str();
        let my = args[i + 1].as_str();
        // X6 咽喉同律（oracle C 钉形）：元素形本地名统一拒绝。
        crate::interp::commands::proc::check_link_local_name(interp, my)?;
        let target = var_key(&qualify(&nsq, other));
        if let Some(frame_idx) = interp.var_frame_idx() {
            let my_sym = interp.syms.borrow_mut().intern(my);
            let target_sym = interp.syms.borrow_mut().intern(&target);
            let vlink = crate::interp::UpvarLink::Global(target_sym);
            // 帧局部槽让位（`variable` 命令同律 degrade_frame_link）：
            // 链接与槽单元不复用——别名名留在槽模型时，槽读旁路 upvar
            // 链（写落槽、读走链 = `set y 5` 后 `set y` 报 no such
            // variable 的二元分裂——io-44.6 refchan watch/post 的
            // namespace upvar c_$chan 钉形 2026-12-09）。
            interp.degrade_frame_link(frame_idx, my, &vlink);
            interp.frames[frame_idx].upvars.insert(my_sym, vlink);
        } else {
            // X7/upvar-NS 族（oracle A/B/D 钉形 2026-12-07）：ns 体的
            // namespace upvar = **命名空间变量链接**——活到 ns 体消
            // 亡（体返回后 `set ::t1::w` 仍读穿、info vars 列 w、写
            // 穿回源）。arena link 条目，键 = 当前 ns 的 my 全键
            // （与 eval 级 upvar 的 set_link 同面；原形无帧静默跳过
            // ——NS-1.1/1.7 六 fail 的根因）。
            let cur_ns = interp
                .syms
                .borrow()
                .get(interp.current_namespace)
                .to_string();
            let my_key = interp.canonical_global_in(&cur_ns, my);
            interp.note_global_key(&target);
            let target_sym = interp.syms.borrow_mut().intern(&target);
            interp.var_arena.root_mut().set_link(&my_key, target_sym);
            interp.top_flush();
            interp.top_slots = None;
        }
        i += 2;
    }
    Ok(Value::empty())
}

const ENS_SUBCOMMANDS: [&str; 3] = ["configure", "create", "exists"];

fn resolve_ensemble_subcmd(sub: &str) -> Result<&'static str> {
    if let Some(exact) = ENS_SUBCOMMANDS.iter().find(|s| **s == sub) {
        return Ok(exact);
    }
    let matches: Vec<&str> = ENS_SUBCOMMANDS
        .iter()
        .filter(|s| s.starts_with(sub))
        .copied()
        .collect();
    if matches.len() == 1 {
        return Ok(matches[0]);
    }
    Err(Error::runtime(
        format!(
            "bad subcommand \"{}\": must be configure, create, or exists",
            sub
        ),
        ErrorCode::InvalidOp,
    ))
}

/// `namespace ensemble subcommand ?arg ...?`
fn ns_ensemble(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 3 {
        return Err(Error::wrong_args_with_usage(
            "namespace ensemble",
            3,
            args.len(),
            "subcommand ?arg ...?",
        ));
    }
    match resolve_ensemble_subcmd(args[2].as_str())? {
        "configure" => ens_configure(interp, &args[3..]),
        "create" => ens_create(interp, &args[3..]),
        "exists" => {
            let mut out = Vec::new();
            for a in &args[3..] {
                // std 族根（::dict 等）= oracle 的真 ensemble（X10）——
                // 未物化时也判 exists（configure 读取按默认表合成）。
                let exists = find_ensemble_key(interp, a.as_str()).is_some()
                    || family_root_key(interp, a.as_str()).is_some();
                out.push(Value::from_bool(exists));
            }
            Ok(Value::from_list(&out))
        }
        _ => unreachable!("resolve_ensemble_subcmd validated"),
    }
}

/// Options accepted by `namespace ensemble create` (tclsh order in the
/// bad-option message).
const ENS_CREATE_OPTIONS: [&str; 6] = [
    "-command",
    "-map",
    "-parameters",
    "-prefixes",
    "-subcommands",
    "-unknown",
];

/// Resolve an ensemble option by exact match or unique prefix (tclsh:
/// `-subcomm` selects `-subcommands`).  `None` = no match or ambiguous.
fn resolve_ens_opt(opt: &str) -> Option<&'static str> {
    if let Some(exact) = ENS_CREATE_OPTIONS.iter().find(|o| **o == opt) {
        return Some(exact);
    }
    let matches: Vec<&'static str> = ENS_CREATE_OPTIONS
        .iter()
        .copied()
        .filter(|o| o.starts_with(opt))
        .collect();
    if matches.len() == 1 {
        Some(matches[0])
    } else {
        None
    }
}

/// Parse a boolean option value (`-prefixes 0`).
fn ens_bool(v: &Value, opt: &str) -> Result<bool> {
    let s = v.as_str();
    if let Some(n) = v.as_int() {
        return Ok(n != 0);
    }
    match s {
        "true" | "yes" | "on" => Ok(true),
        "false" | "no" | "off" => Ok(false),
        _ => Err(Error::runtime(
            format!("expected boolean value but got \"{}\" for \"{}\"", s, opt),
            ErrorCode::Generic,
        )),
    }
}

/// Parse a `-map` value: pairs of subcommand → implementation prefix.
/// The implementation prefix's FIRST word is qualified against the
/// backing namespace at set time (tclsh: `-map {b b}` reads back as
/// `{b ::b}`); remaining words stay as typed.
fn parse_ens_map(interp: &Interp, ns: &str, v: &Value) -> Result<Vec<(String, Vec<String>)>> {
    let _ = ns;
    let items = v.as_list().ok_or_else(|| {
        Error::runtime(
            "missing value to go with key".to_string(),
            ErrorCode::InvalidOp,
        )
    })?;
    if items.len() % 2 != 0 {
        return Err(Error::runtime(
            "missing value to go with key".to_string(),
            ErrorCode::InvalidOp,
        ));
    }
    let mut map = Vec::new();
    let mut i = 0;
    while i < items.len() {
        let sub = items[i].as_str().to_string();
        let impl_val = &items[i + 1];
        let words: Vec<String> = impl_val
            .as_list()
            .unwrap_or_else(|| vec![impl_val.clone()])
            .iter()
            .map(|w| w.as_str().to_string())
            .collect();
        if words.is_empty() {
            return Err(Error::runtime(
                "ensemble subcommand implementations must be non-empty lists".to_string(),
                ErrorCode::InvalidOp,
            ));
        }
        // The implementation prefix's first word qualifies against the
        // namespace current AT SET TIME (tclsh: `-map {b b}` configured
        // at global reads back `{b ::b}`; inside the namespace it reads
        // `{b ::ns::b}`).
        let first = if words[0].starts_with("::") {
            words[0].clone()
        } else {
            qualify(
                interp.syms.borrow().get(interp.current_namespace),
                &words[0],
            )
        };
        let mut resolved = vec![first];
        resolved.extend_from_slice(&words[1..]);
        map.push((sub, resolved));
        i += 2;
    }
    Ok(map)
}

/// `namespace ensemble create ?option value ...?` — registers the current
/// namespace as an ensemble command (`-command name` overrides the name).
fn ens_create(interp: &mut Interp, opts: &[Value]) -> Result<Value> {
    if !opts.len().is_multiple_of(2) {
        return Err(Error::wrong_args_with_usage(
            "namespace ensemble create",
            2,
            opts.len() + 2,
            "?option value ...?",
        ));
    }
    let ns = interp.current_namespace.clone();
    // The ensemble command is named after the namespace and lives in its
    // PARENT (tclsh: `namespace eval ns {namespace ensemble create}` yields
    // the command `ns`, callable from the parent level).
    let mut name = if interp.syms.borrow().get(ns) == "::" {
        interp.syms.borrow().get(ns).to_string()
    } else {
        let tail = interp
            .syms
            .borrow()
            .get(ns)
            .rsplit("::")
            .next()
            .unwrap_or("")
            .to_string();
        match parent_of(interp.syms.borrow().get(ns)) {
            p if p == "::" => tail,
            p => format!("{}::{}", p, tail),
        }
    };
    let mut def = crate::interp::EnsembleDef {
        namespace: interp.syms.borrow().get(ns).to_string(),
        map: Vec::new(),
        map_vals: Vec::new(),
        prefixes: true,
        subcommands: None,
        unknown: None,
        parameters: Vec::new(),
    };
    let mut i = 0;
    while i < opts.len() {
        let val = &opts[i + 1];
        let opt = match resolve_ens_opt(opts[i].as_str()) {
            Some(o) => o,
            None => {
                let list: Vec<&str> = ENS_CREATE_OPTIONS.to_vec();
                return Err(Error::runtime(
                    format!(
                        "bad option \"{}\": must be {}",
                        opts[i].as_str(),
                        join_or(&list)
                    ),
                    ErrorCode::InvalidOp,
                ));
            }
        };
        match opt {
            "-command" => name = qualify(interp.syms.borrow().get(ns), val.as_str()),
            "-map" => def.set_map(parse_ens_map(interp, interp.syms.borrow().get(ns), val)?),
            "-parameters" => {
                def.parameters = val
                    .as_list()
                    .unwrap_or_default()
                    .iter()
                    .map(|s| s.as_str().to_string())
                    .collect();
            }
            "-prefixes" => def.prefixes = ens_bool(val, opt)?,
            "-subcommands" => {
                def.subcommands = Some(
                    val.as_list()
                        .unwrap_or_default()
                        .iter()
                        .map(|s| s.as_str().to_string())
                        .collect(),
                );
            }
            "-unknown" => {
                def.unknown = Some(
                    val.as_list()
                        .unwrap_or_default()
                        .iter()
                        .map(|s| s.as_str().to_string())
                        .collect(),
                );
            }
            _ => unreachable!(),
        }
        i += 2;
    }
    // M3 失效完备清单补点：ensemble 命令注册进 dispatch 解析链（procs
    // 之后、builtins **之前**——eval.rs dispatch_values_inner 顺序），
    // 叶名撞上 Tier1 折叠名单（如 `namespace eval incr {namespace
    // ensemble create}`）即从折叠 op 的下方遮蔽内建。不 bump 的窗口：
    // 既有编译单元的折叠 incr 继续写变量，分派面却已解析到 ensemble
    // （h3 探针定谳：tclsh/树遍历报 unknown subcommand，interp/jit=n=6）。
    // invalidate(Tier1LeafRenamed) 自带叶名过滤——非 Tier1 名的 ensemble 零成本。
    interp.invalidate(InvalidationReason::Tier1LeafRenamed { key: &name });
    // tclsh's ensemble create replaces an existing command of that name
    // (`proc e f {}` then `namespace ensemble create -command e`).
    let bare = name.trim_start_matches("::").to_string();
    for key in [name.as_str(), bare.as_str()] {
        if !key.is_empty() && interp.cmd.entry_get(key).is_some() {
            interp.cmd_mutate(key, "")?;
        }
    }
    if interp
        .cmd
        .ensemble_insert(name.clone(), Rc::new(def))
        .is_none()
    {
        interp.note_new_command(&name);
    }
    interp.invalidate(InvalidationReason::TableMutated);
    Ok(Value::empty())
}

/// [`find_ensemble_key`] plus an `Rc` handle to the ensemble's definition, for
/// dispatch (O(1) refcount bump, zero deep clone).
/// ens_resolve 命中的子命令注册名（export 别名 → 其注册词；无命中回
/// 原词——50.5b 头 "launch event" 面）。
fn ens_matched_name(def: &crate::interp::EnsembleDef, sub: &str) -> String {
    // 精确命中 -map 键即注册名；缩写 → 唯一前缀解析（ensemble 子命令
    // 解析同款——50.5b 钉形：`launch ev` 头 = "launch event"）。
    if def.map.iter().any(|(k, _)| k == sub) {
        return sub.to_string();
    }
    let hits: Vec<&String> = def
        .map
        .iter()
        .map(|(k, _)| k)
        .filter(|k| k.starts_with(sub))
        .collect();
    if let [one] = hits.as_slice() {
        return (*one).clone();
    }
    sub.to_string()
}

/// Resolve an ensemble command name — 公共核单源（ARCH-TODO §5 step-2，
/// 2026-12-06）：委托 [`resolve_command_common`]（当前 ns → path → 全局
/// 双形 → 相对限定 → abs-simple 的 Ensemble/Alias facet）+ alias 链跟
/// 进。旧手拼八臂（as-typed 先于 qualified 的次序倒置随之归一——oracle
/// 解析律 = 当前 ns 限定先行）。
pub(crate) fn find_ensemble_key(interp: &Interp, name: &str) -> Option<String> {
    match resolve_command_common(interp, name) {
        Some((key, CmdFacet::Ensemble)) => Some(key),
        Some((key, CmdFacet::Alias)) => {
            // Import alias pointing at an ensemble: the origin chain lands
            // on the backing command.
            let origin = origin_of(interp, &key)?;
            interp.cmd.ensemble_contains(&origin).then_some(origin)
        }
        _ => None,
    }
}

#[allow(dead_code)]
pub(crate) fn find_ensemble(
    interp: &Interp,
    name: &str,
) -> Option<(String, Rc<crate::interp::EnsembleDef>)> {
    let key = find_ensemble_key(interp, name)?;
    let def = interp.cmd.ensemble_get(&key).cloned()?;
    Some((key, def))
}

/// The ensemble's candidate subcommands: `-subcommands` when configured,
/// otherwise the backing namespace's exported commands (procs and import
/// aliases one level under the namespace matching its export patterns).
fn ens_subcommand_usage(def: &crate::interp::EnsembleDef) -> String {
    let mut usage = String::new();
    for p in &def.parameters {
        if !usage.is_empty() {
            usage.push(' ');
        }
        usage.push_str(&crate::value::tcl_quote(p));
    }
    if !usage.is_empty() {
        usage.push(' ');
    }
    usage.push_str("subcommand ?arg ...?");
    usage
}

fn ens_candidates(interp: &Interp, def: &crate::interp::EnsembleDef) -> Vec<String> {
    if let Some(subs) = &def.subcommands {
        return subs.clone();
    }
    if !def.map.is_empty() {
        // A non-empty -map defines the subcommand set by itself (tclsh
        // 43.1: with `-map {a x1 b x2}` a miss lists "a, or b", not the
        // exported procs).
        let mut keys: Vec<String> = def.map.iter().map(|(k, _)| k.clone()).collect();
        keys.sort();
        keys.dedup();
        return keys;
    }
    let exports = interp
        .ns
        .namespaces
        .get(&def.namespace)
        .map(|info| info.export_patterns.clone())
        .unwrap_or_default();
    let prefix = ns_child_prefix(&def.namespace);
    let mut names: Vec<String> = interp
        .cmd
        .proc_keys()
        .map(|s| s.as_str())
        .chain(interp.cmd.alias_keys().map(|s| s.as_str()))
        // Nested ensembles are commands too (`ns x0 z`: x0's
        // `namespace ensemble create` registered ::ns::x0).
        .chain(interp.cmd.ensemble_keys().map(|s| s.as_str()))
        // Class/object commands are commands like any other for
        // `namespace export` + ensemble dispatch (oo-2.7: exported class
        // `s` becomes the ensemble subcommand `k s`).
        .chain(interp.cmd.object_keys().map(|s| s.as_str()))
        .chain(interp.cmd.builtin_keys().map(|s| s.as_str()))
        .filter_map(|k| {
            k.strip_prefix(&prefix)
                .filter(|rest| !rest.contains("::"))
                .filter(|rest| exports.iter().any(|e| crate::interp::glob_match(e, rest)))
                .map(|rest| rest.to_string())
        })
        .collect();
    names.sort();
    names.dedup();
    names
}

/// Resolve `sub` against an ensemble: exact map key, exact candidate, then
/// (when prefixes are on) a unique prefix over map keys + candidates.
/// `Ok(Some(words))` = implementation prefix; `Ok(None)` = no match.
/// `Err` = ambiguous prefix (tclsh lists only the matching candidates).
fn ens_resolve(
    interp: &Interp,
    def: &crate::interp::EnsembleDef,
    sub: &str,
) -> Result<Option<Vec<String>>> {
    if let Some((_, words)) = def.map.iter().find(|(k, _)| k == sub) {
        return Ok(Some(words.clone()));
    }
    let candidates = ens_candidates(interp, def);
    let exported_hit = candidates.iter().any(|c| c == sub);
    if exported_hit {
        // A global ensemble invokes its exported tail unqualified (tclsh's
        // invalid-command text is `foobarconfigure`, not `::foobarconfigure`).
        return Ok(Some(vec![if def.namespace == "::" {
            sub.to_string()
        } else {
            qualify(&def.namespace, sub)
        }]));
    }
    if def.prefixes {
        // Prefix pool: map keys first, then the candidates.
        let mut pool: Vec<String> = def.map.iter().map(|(k, _)| k.clone()).collect();
        for c in &candidates {
            if !pool.contains(c) {
                pool.push(c.clone());
            }
        }
        let matches: Vec<&String> = pool.iter().filter(|s| s.starts_with(sub)).collect();
        if matches.len() == 1 {
            let m = matches[0];
            if let Some((_, words)) = def.map.iter().find(|(k, _)| k == m) {
                return Ok(Some(words.clone()));
            }
            return Ok(Some(vec![if def.namespace == "::" {
                (*m).clone()
            } else {
                qualify(&def.namespace, m)
            }]));
        }
        if matches.len() > 1 {
            let listed: Vec<&str> = matches.iter().map(|s| s.as_str()).collect();
            return Err(Error::runtime(
                format!(
                    "unknown or ambiguous subcommand \"{}\": must be {}",
                    sub,
                    join_or(&listed)
                ),
                ErrorCode::InvalidOp,
            ));
        }
    }
    Ok(None)
}

/// The no-match error for `sub` (candidates listed in tclsh's format).
fn ens_miss_error(interp: &Interp, def: &crate::interp::EnsembleDef, sub: &str) -> Error {
    let mut candidates = ens_candidates(interp, def);
    // Map keys are candidates too (tclsh: `-map {a a}` + miss lists `a`).
    for (k, _) in &def.map {
        if !candidates.contains(k) {
            candidates.push(k.clone());
        }
    }
    if let Some(subs) = &def.subcommands {
        if subs.is_empty() || candidates.is_empty() {
            // fall through to the same wording as below
        }
    }
    if candidates.is_empty() {
        return Error::runtime(
            format!(
                "unknown subcommand \"{}\": namespace {} does not export any commands",
                sub, def.namespace
            ),
            ErrorCode::InvalidOp,
        );
    }
    // tclsh lists the candidates sorted, whatever order -subcommands
    // declared them in (tm.tcl's {add remove list} → "add, list, or
    // remove").
    candidates.sort();
    let listed: Vec<&str> = candidates.iter().map(|s| s.as_str()).collect();
    let word = if def.prefixes {
        "unknown or ambiguous subcommand"
    } else {
        "unknown subcommand"
    };
    Error::runtime(
        format!("{} \"{}\": must be {}", word, sub, join_or(&listed)),
        ErrorCode::InvalidOp,
    )
}

// ---------------------------------------------------------------------------
// D-39① ensstep 批（2026-11-30，oracle tclsh9.1 实测钉形 /tmp/ensp 矩阵）：
// ensemble 命令的 exec-trace 步事件双发 + cmdtext 改写形。
//
// oracle 9.1 的标准族（string/dict/namespace/info/file/chan/clock/array/
// binary/encoding/zlib…）真身是 ensemble（`namespace ensemble exists
// ::string` → 1），子命令经 -map 分派到 `::tcl::<family>::<sub>` 内部命令
// （b_internals 钉形：::tcl::string::toupper 是 C 命令，::string 本体是
// ensemble）。分派时内层改写调用自身也是一次命令求值——动态范围内每条
// 命令一步的语义下**多出一对步事件**（cmdtext = 改写形，原词形在前、
// 改写形在后；leavestep 反序：改写形先、原词形后——a_string_step 钉形，
// 修正 D-39 旧档「解析形在前」的误读）。子命令不解析（unknown/ambiguous
// ）时只发原词形对（d_errors unknown-sub 钉形）；改写对的 leave 携带内层
// 完成码/结果（wrong-args 钉形：code 1 + 用语消息）。binary encode/decode
// 自身又是 ensemble（i_rewritten 钉形：三事件级联）。
//
// rtcl 走分派站点复刻路线（D-39 路线 b）：std 族在
// invoke_builtin_traced 的 builtin 括号内、用户 ensemble 在
// dispatch_ensemble 的分派点，按改写形补一对 exec_step_begin/end。无
// trace 会话零新增开销：std 族 builtin 走 dispatch_call 快路径（不进
// invoke_builtin_traced）；用户 ensemble 在 wrapper 与改写臂入口各一个
// exec_traces.is_empty() 早退（ensloop A/B：无早退 +1.54% 超红线，早退
// 后复测归位）。
// ---------------------------------------------------------------------------

/// oracle 9.1 `::string` 的 -map 子命令表（configure 实测）。rtcl 独有的
/// `byterange` 不在表内——oracle 对其报 unknown subcommand，不发改写对。
const ENS_STRING_SUBS: &[&str] = &[
    "cat",
    "compare",
    "equal",
    "first",
    "index",
    "insert",
    "is",
    "last",
    "length",
    "map",
    "match",
    "range",
    "repeat",
    "replace",
    "reverse",
    "tolower",
    "totitle",
    "toupper",
    "trim",
    "trimleft",
    "trimright",
    "wordend",
    "wordstart",
];
const ENS_DICT_SUBS: &[&str] = &[
    "append",
    "create",
    "exists",
    "filter",
    "for",
    "get",
    "getdef",
    "getwithdefault",
    "incr",
    "info",
    "keys",
    "lappend",
    "map",
    "merge",
    "remove",
    "replace",
    "set",
    "size",
    "unset",
    "update",
    "values",
    "with",
];
const ENS_NAMESPACE_SUBS: &[&str] = &[
    "children",
    "code",
    "current",
    "delete",
    "ensemble",
    "eval",
    "exists",
    "export",
    "forget",
    "import",
    "inscope",
    "origin",
    "parent",
    "path",
    "qualifiers",
    "tail",
    "unknown",
    "upvar",
    "which",
];

const ENS_FILE_SUBS: &[&str] = &[
    "atime",
    "attributes",
    "channels",
    "copy",
    "delete",
    "dirname",
    "executable",
    "exists",
    "extension",
    "home",
    "isdirectory",
    "isfile",
    "join",
    "link",
    "lstat",
    "mtime",
    "mkdir",
    "nativename",
    "normalize",
    "owned",
    "pathtype",
    "readable",
    "readlink",
    "rename",
    "rootname",
    "separator",
    "size",
    "split",
    "stat",
    "system",
    "tail",
    "tempdir",
    "tempfile",
    "tildeexpand",
    "type",
    "volumes",
    "writable",
];
const ENS_CHAN_SUBS: &[&str] = &[
    "blocked",
    "close",
    "copy",
    "create",
    "eof",
    "event",
    "flush",
    "gets",
    "isbinary",
    "names",
    "pending",
    "pipe",
    "pop",
    "postevent",
    "push",
    "puts",
    "read",
    "seek",
    "tell",
    "truncate",
    "configure",
];
const ENS_CLOCK_SUBS: &[&str] = &[
    "add",
    "clicks",
    "format",
    "microseconds",
    "milliseconds",
    "monotonic",
    "scan",
    "seconds",
];
const ENS_ARRAY_SUBS: &[&str] = &[
    "anymore",
    "default",
    "donesearch",
    "exists",
    "for",
    "get",
    "names",
    "nextelement",
    "set",
    "size",
    "startsearch",
    "statistics",
    "unset",
];
const ENS_BINARY_SUBS: &[&str] = &["format", "scan", "encode", "decode"];
const ENS_ENCODING_SUBS: &[&str] = &[
    "convertfrom",
    "convertto",
    "dirs",
    "names",
    "profiles",
    "system",
    "user",
];
const ENS_ZLIB_SUBS: &[&str] = &[
    "adler32",
    "compress",
    "crc32",
    "decompress",
    "deflate",
    "gunzip",
    "gzip",
    "inflate",
    "push",
    "stream",
];
/// `::tcl::binary::encode` / `::tcl::binary::decode` 的 -map（级联第二级
/// ：configure 实测，-prefixes **0**——仅精确名）。
const ENS_BINARY_ENCDEC_SUBS: &[&str] = &["hex", "uuencode", "base64"];

/// std 族改写目标通式 `::tcl::<family>::<sub>` 的例外（configure 实测钉
/// 形）：chan configure → ::fconfigure；info object/class → ::oo:: 组。
fn ens_family_target(fam: &str, sub: &str) -> String {
    match (fam, sub) {
        ("chan", "configure") => "::fconfigure".to_string(),
        ("info", "object") => "::oo::InfoObject".to_string(),
        ("info", "class") => "::oo::InfoClass".to_string(),
        _ => format!("::tcl::{}::{}", fam, sub),
    }
}

pub(crate) fn ens_family_subs(fam: &str) -> Option<(&'static [&'static str], bool)> {
    Some(match fam {
        "string" => (ENS_STRING_SUBS, true),
        "dict" => (ENS_DICT_SUBS, true),
        "namespace" => (ENS_NAMESPACE_SUBS, true),
        "info" => (crate::interp::cmd_meta::INFO_ENSEMBLE, true),
        "file" => (ENS_FILE_SUBS, true),
        "chan" => (ENS_CHAN_SUBS, true),
        "clock" => (ENS_CLOCK_SUBS, true),
        "array" => (ENS_ARRAY_SUBS, true),
        "binary" => (ENS_BINARY_SUBS, true),
        "encoding" => (ENS_ENCODING_SUBS, true),
        "zlib" => (ENS_ZLIB_SUBS, true),
        _ => return None,
    })
}

/// 子命令词解析（oracle 语义，Tcl_GetIndexFromObj）：精确名优先，其余在
/// 表内唯一前缀（prefixes=false 时仅精确名）；无匹配/歧义 → None。
fn ens_resolve_table_sub(
    subs: &'static [&'static str],
    word: &str,
    prefixes: bool,
) -> Option<&'static str> {
    if let Some(hit) = subs.iter().find(|s| **s == word) {
        return Some(hit);
    }
    if !prefixes || word.is_empty() {
        return None;
    }
    let matches: Vec<&'static str> = subs
        .iter()
        .copied()
        .filter(|s| s.starts_with(word))
        .collect();
    if matches.len() == 1 {
        Some(matches[0])
    } else {
        None
    }
}

/// std 族 builtin 分派的改写形（步事件 cmdtext 的词向量）。`None` = 子命
/// 令不解析（oracle 只发原词形对）或非 ensemble 族命令。binary
/// encode/decode 返回两级改写（级联，i_rewritten 钉形）。
pub(crate) fn ens_step_rewrites(cmd_name: &str, args: &[Value]) -> Option<Vec<Vec<Value>>> {
    if args.len() < 2 {
        return None;
    }
    // 族名 = 命令名末段（bare / ::qualified 同形——std 族都是顶层命令）。
    let fam = cmd_name.rsplit("::").next()?;
    let (subs, prefixes) = ens_family_subs(fam)?;
    let sub = ens_resolve_table_sub(subs, args[1].as_str(), prefixes)?;
    let mut rw1: Vec<Value> = vec![Value::from_str(&ens_family_target(fam, sub))];
    rw1.extend(args[2..].iter().cloned());
    let mut out = vec![rw1];
    if fam == "binary" && (sub == "encode" || sub == "decode") {
        // 第二级：args[2] 是内层 ensemble 的子命令词（仅精确名）。
        if let Some(word2) = args.get(2) {
            if let Some(sub2) = ens_resolve_table_sub(ENS_BINARY_ENCDEC_SUBS, word2.as_str(), false)
            {
                let mut rw2: Vec<Value> = vec![Value::from_str(&format!(
                    "::tcl::binary::{}::{}",
                    sub, sub2
                ))];
                rw2.extend(args[3..].iter().cloned());
                out.push(rw2);
            }
        }
    }
    Some(out)
}

/// Seed the errorInfo for the bad-completion errors raised at the
/// `-unknown` handler site (47.4): a fresh info — message plus the
/// `result of ensemble unknown subcommand handler: <call>` tag — that the
/// enclosing harness then appends `invoked from within` to.
fn ens_tag_handler_error(interp: &mut Interp, msg: &str, call_text: &str) {
    interp.error_state.set_err_info(Some(format!(
        "{}\n    result of ensemble unknown subcommand handler: {}",
        msg, call_text
    )));
}

/// Ensemble command dispatch: `ens sub ?args...?`.
///
/// D-39① ensstep 批：direct-trace 面（oracle direct-ue 钉形）——ensemble
/// 命令自身在册时，enter/leave 以**原词形**发（与 builtin 面同形）；
/// enterstep/leavestep 记录在册则把本键推入 step 栈（改写对与目标体命令
/// 的步事件经 exec_step_begin 快照照发本键——oracle direct-ue-entstep：
/// 改写步 + 目标 proc 体命令皆以本键发）。invoke_builtin_traced 的
/// ensemble 对应面；无 trace 会话一个判空即走。
#[inline]
pub(crate) fn dispatch_ensemble(
    interp: &mut Interp,
    ens_key: &str,
    def: Rc<crate::interp::EnsembleDef>,
    args: &[Value],
) -> Result<Value> {
    // 无 trace 会话零成本早退（ensloop 红线）——exec_step_running 的
    // 装载也省掉。
    if interp.debug.exec_traces.is_empty() {
        return dispatch_ensemble_resolved(interp, ens_key, &def, args);
    }
    let traced = interp.debug.trace_guards.step_running() == 0;
    let (exec_key, cmdtext) = if traced {
        if interp.debug.exec_traces.contains_key(ens_key) {
            let t = Value::from_list(args).as_str().to_string();
            (Some(ens_key.to_string()), Some(t))
        } else {
            (None, None)
        }
    } else {
        (None, None)
    };
    if let (Some(k), Some(t)) = (&exec_key, &cmdtext) {
        interp.exec_fire_enter(k, t, None)?;
    }
    let step_key = if let Some(k) = exec_key.as_ref() {
        if interp.debug.exec_traces.get(k).is_some_and(|v| {
            v.iter()
                .any(|t| t.ops.iter().any(|o| o == "enterstep" || o == "leavestep"))
        }) {
            Some(k.clone())
        } else {
            None
        }
    } else {
        None
    };
    if let Some(k) = &step_key {
        let ids: Vec<u64> = interp
            .debug
            .exec_traces
            .get(k)
            .map(|v| {
                v.iter()
                    .filter(|t| t.ops.iter().any(|o| o == "enterstep" || o == "leavestep"))
                    .map(|t| t.id)
                    .collect()
            })
            .unwrap_or_default();
        interp.debug.trace_guards.push_step((k.clone(), ids));
    }
    let result = dispatch_ensemble_resolved(interp, ens_key, &def, args);
    if step_key.is_some() {
        interp.debug.trace_guards.pop_step();
    }
    if let (Some(k), Some(t)) = (&exec_key, &cmdtext) {
        let (code, res) = match &result {
            Ok(v) => ("0", v.as_str().to_string()),
            Err(e) if interp.err_is_error(e) => ("1", e.message_text().to_string()),
            Err(e) if e.is_break() => ("3", String::new()),
            Err(e) if e.is_continue() => ("4", String::new()),
            Err(e) => ("1", e.message_text()),
        };
        if let Err(le) = interp.exec_fire_leave(k, t, code, &res, None) {
            return Err(le);
        }
    }
    result
}

/// The ensemble dispatch proper (untraced path = the whole cost).
///
/// 改写形步括号共用站点（主解析臂 / -unknown 重试臂 / handler 前缀重试
/// 臂 / handler 调用）：无 trace 会话直呼 dispatch_values（旧 ens_run
/// 形，热臂零新增）；有 trace 走 dispatch_dynamic（exec_step_begin/end
/// 括号，cmdtext = 改写形词向量）。
#[inline]
fn ens_step_dispatch(interp: &mut Interp, call: &[Value]) -> Result<Value> {
    if interp.debug.exec_traces.is_empty() {
        interp.dispatch_values(call)
    } else {
        // 改写形分派窗（errframe 批）：被派发词向量是改写形，step fire
        // 的专帧文本随之（oracle f2g 钉形 `::ue a`）——置位覆写、双路
        // 恒清（错误路径不留窗）。
        let ft = Value::from_list(call).as_str().to_string();
        interp.step_frame_override = Some(ft);
        let r = super::super::vm_exec::dispatch_dynamic(interp, call);
        interp.step_frame_override = None;
        r
    }
}

fn dispatch_ensemble_resolved(
    interp: &mut Interp,
    ens_key: &str,
    def: &crate::interp::EnsembleDef,
    args: &[Value],
) -> Result<Value> {
    let words = &args[1..];
    // `-parameters`: that many leading words are ALWAYS parameter values
    // (kept so at least one word remains for the subcommand).
    // Parameters are required words before the subcommand; with only
    // parameter words left there is no subcommand and the usage lists the
    // parameter names (tclsh `ns param1 subcommand ?arg ...?`).
    let nparams = def.parameters.len().min(words.len());
    let (params, rest) = words.split_at(nparams);
    if rest.is_empty() {
        let usage = ens_subcommand_usage(def);
        // 预渲染固化（N2/icu 2026-12-14）：bare-call 的 wrong-args 头 =
        // **调用形**（args[0] 自装）——以 WrongArgsMsg 固化，外层
        // fill_wrong_args（tcltest uplevel 站点等）不得改写（oracle 钉
        // 形：tcltest 体 `icu convertfrom` → "icu convertfrom
        // ?-profile ..."，非 "uplevel convertfrom ..."——msgcat-18.1 同
        // 机制）。
        return Err(Error::wrong_args_msg(format!(
            "wrong # args: should be \"{} {}\"",
            args[0].as_str(),
            usage
        )));
    }
    let sub = rest[0].as_str();

    // 热径：精确命中 `-map` 条目——复用预建 Value 词前缀（免 Vec<String>
    // 克隆与逐词 Value::from_str），栈上 SmallVec 装配调用向量（≤8 词零
    // 堆分配）；无 trace 会话且首词为 `::` 规范 proc 时直入 call_proc
    // （与 dispatch_values_resolve 首臂同序），有 trace 仍走 ens_step_dispatch
    // 保持 ensstep 改写步事件逐字节同形。
    if let Some(mi) = def.map.iter().position(|(k, _)| k == sub) {
        let mut call: smallvec::SmallVec<[Value; 8]> = smallvec::SmallVec::new();
        call.extend(def.map_vals[mi].iter().cloned());
        call.extend(params.iter().cloned());
        call.extend(rest[1..].iter().cloned());
        // ensemble rewrite 状态（tclEnsemble.c TclInitRewriteEnsemble
        // 链式规则；namespace-50.x 钉族）：source 仅根记（根调用词）；
        // removed = 2+numParameters、inserted = prefix 词数+numParameters；
        // 嵌套：inserted < new_r → removed += new_r-inserted、inserted =
        // new_i；否则 inserted += new_i-new_r。wrong-args 消息构建时消费，
        // 分发后 restore 外层状态。
        let saved = interp.ens_rewrite.take();
        {
            let params_n = def.parameters.len();
            let (new_r, new_i) = (2 + params_n, def.map_vals[mi].len() + params_n);
            let (src, r, i, arg_positions) = match saved.as_ref() {
                None => {
                    // oracle sourceObjs = **完整** objv——removed 只控消息
                    // 头打印数（嵌套链 bump removed → 头扩到 "a b d"，
                    // 50.3 钉形；全词留存供链上任意层取用）。
                    let sub_pos = 1 + params_n;
                    let mut positions: Vec<usize> = (1..1 + params_n).collect();
                    positions.extend(sub_pos + 1..args.len());
                    // lazy 视图实参（arithseries / lazy concat）：经**临时
                    // 规范列表**渲染（字节同形）——不得经 as_str 物化原值
                    // 的字节面（oracle sourceObjs 只取读不落 obj->bytes；
                    // lseq-3.14 array for 钉形）。
                    let words: Vec<String> = args
                        .iter()
                        .map(|v| match v.lazy_len() {
                            Some(len) => {
                                let mut elems = Vec::with_capacity(len);
                                for i in 0..len {
                                    elems.push(v.lazy_get(i).unwrap_or_else(Value::empty));
                                }
                                Value::from_list(&elems).as_str().to_string()
                            }
                            None => v.as_str().to_string(),
                        })
                        .collect();
                    (words, new_r, new_i, positions)
                }
                Some(rw) => {
                    let (s, r0, i0) = (&rw.source, rw.removed, rw.inserted);
                    let mut src = s.clone();
                    // This ensemble's subcommand is argument `params_n` of
                    // the target call; map it back to the root source word
                    // and record the resolved name (dynamic `$s` → `s2`).
                    if let Some(&pos) = rw.arg_positions.get(params_n) {
                        if pos < src.len() {
                            src[pos] = ens_matched_name(def, sub);
                        }
                    }
                    let mut positions = Vec::with_capacity(rw.arg_positions.len());
                    positions.extend(rw.arg_positions.iter().take(params_n).copied());
                    positions.extend(rw.arg_positions.iter().skip(params_n + 1).copied());
                    if i0 < new_r {
                        (src, r0 + new_r - i0, new_i, positions)
                    } else {
                        (src, r0, i0 + new_i - new_r, positions)
                    }
                }
            };
            interp.ens_rewrite = Some(crate::error::EnsRewrite {
                source: src,
                removed: r,
                inserted: i,
                arg_positions,
            });
        }
        let out = if interp.debug.exec_traces.is_empty() {
            match def.map[mi].1.first() {
                // Global proc fast path; a builtin/ensemble target falls
                // through to ordinary dispatch *inside* the rewrite scope
                // (dispatching after restore loses namespace-50.2's head).
                Some(target) if target.starts_with("::") => {
                    match interp
                        .cmd
                        .proc_get(target.as_str())
                        .or_else(|| interp.cmd.proc_get(target.trim_start_matches("::")))
                        .cloned()
                    {
                        Some(proc_def) => {
                            interp.error_state.set_err_code_raised(false);
                            Some(interp.call_proc(&proc_def, &call, target.as_str(), None))
                        }
                        None => Some(interp.dispatch_values(&call)),
                    }
                }
                _ => Some(interp.dispatch_values(&call)),
            }
        } else {
            // trace 在席路径统一经 ens_step_dispatch（置位
            // step_frame_override = 改写形文本，供 errframe 专帧
            // `(enter/leave trace on "::ue a")` 使用）。
            Some(ens_step_dispatch(interp, &call))
        };
        // ARCH-TODO D2：wrong-args 作用域内即席渲染（原 Display take
        // 副作用面）并固化为 WrongArgsMsg——ns_split 转发器族的预渲染
        // WrongArgsMsg 原样通过（Display of WrongArgsMsg 本不消费状态）。
        let out = out.map(|r| r.map_err(|e| render_ens_wrong_args(interp, e)));
        interp.ens_rewrite = saved;
        return match out {
            Some(r) => r,
            None => interp.dispatch_values(&call),
        };
    }

    match ens_resolve(interp, def, sub) {
        Err(e) => return Err(e),
        Ok(Some(impl_words)) => {
            // Tcl ensemble 协议（tclEnsemble.c TclInvokeEnsemble，N2/icu
            // 2026-12-14）：builtin 实现面收到的 objv[0] = **调用形** =
            // ensemble 调用词 + " " + 匹配子命令名（oracle 钉形：`icu
            // normalize` 裸调 → "icu normalize ?-profile ...?"；全路径 →
            // "::tcl::unsupported::icu normalize ..."），且以解析的
            // Tcl_ObjCmd **直派**（组合名不再走名字解析）。proc 实现面
            // 不改（50.x 钉族依赖 resolved 名 + ens_rewrite 机制）。
            let impl_is_alias = interp.aliases.contains_key(impl_words[0].as_str())
                || interp
                    .aliases
                    .contains_key(impl_words[0].trim_start_matches("::"));
            if interp.cmd.proc_get(&impl_words[0]).is_none() && !impl_is_alias {
                if let Some(f) = interp.cmd.builtin_get(&impl_words[0]) {
                    let matched = impl_words[0]
                        .rsplit("::")
                        .next()
                        .unwrap_or(impl_words[0].as_str())
                        .to_string();
                    let mut call: smallvec::SmallVec<[Value; 8]> = smallvec::SmallVec::new();
                    call.push(Value::from_str(&format!(
                        "{} {}",
                        args[0].as_str(),
                        matched
                    )));
                    call.extend(params.iter().cloned());
                    call.extend(rest[1..].iter().cloned());
                    interp.error_state.set_err_code_raised(false);
                    interp.enter_command_level()?;
                    let r = f(interp, &call);
                    interp.leave_command_level();
                    // WrongNumArgs 预渲染固化（同 bare-call 律——外层
                    // fill 不得用站点词改写调用形头；oracle 同形）。
                    return match r {
                        Err(Error::WrongNumArgs {
                            command,
                            expected,
                            actual,
                            usage,
                        }) => {
                            let _ = actual;
                            Err(Error::wrong_args_plain(&command, expected, &usage))
                        }
                        other => other,
                    };
                }
            }
            let mut call: smallvec::SmallVec<[Value; 8]> = smallvec::SmallVec::new();
            call.extend(impl_words.iter().map(|w| Value::from_str(w.as_str())));
            call.extend(params.iter().cloned());
            call.extend(rest[1..].iter().cloned());
            // rewrite 状态：与 map 快路径同链式规则；source[1] = 解析后的
            // 子命令全名（50.5b 钉形：`launch ev` 的头 = "launch event"——
            // 缩写展开为匹配的注册名）。
            let saved = interp.ens_rewrite.take();
            {
                let params_n = def.parameters.len();
                let (new_r, new_i) = (2 + params_n, impl_words.len() + params_n);
                let (src, r, i, arg_positions) = match &saved {
                    None => {
                        // 全词留存（同 map 快路径），子命令位换解析后的
                        // 注册名（50.5b 钉形：`launch ev` 头 = "launch
                        // event"）。-parameters 形的子命令位 = 1+params_n
                        // （ens3-C 钉形：p2 v1 v2 y 的 [1] 是参数非子命令）。
                        let mut src: Vec<String> =
                            args.iter().map(|v| v.as_str().to_string()).collect();
                        let sub_pos = 1 + params_n;
                        if sub_pos < src.len() {
                            src[sub_pos] = ens_matched_name(def, sub);
                        }
                        let mut positions: Vec<usize> = (1..1 + params_n).collect();
                        positions.extend(sub_pos + 1..args.len());
                        (src, new_r, new_i, positions)
                    }
                    Some(rw) => {
                        let mut src = rw.source.clone();
                        if let Some(&pos) = rw.arg_positions.get(params_n) {
                            if pos < src.len() {
                                src[pos] = ens_matched_name(def, sub);
                            }
                        }
                        let mut positions = Vec::with_capacity(rw.arg_positions.len());
                        positions.extend(rw.arg_positions.iter().take(params_n).copied());
                        positions.extend(rw.arg_positions.iter().skip(params_n + 1).copied());
                        if rw.inserted < new_r {
                            (src, rw.removed + new_r - rw.inserted, new_i, positions)
                        } else {
                            (src, rw.removed, rw.inserted + new_i - new_r, positions)
                        }
                    }
                };
                interp.ens_rewrite = Some(crate::error::EnsRewrite {
                    source: src,
                    removed: r,
                    inserted: i,
                    arg_positions,
                });
            }
            // D-39① ensstep 批：改写形步事件对（u1/u7 钉形——解析成功
            // 才发；ens_step_dispatch = 无 trace 直呼 / 有 trace 挂
            // exec_step_begin/end 括号）。wrong-args 即席渲染（D2）。
            let r = ens_step_dispatch(interp, &call).map_err(|e| render_ens_wrong_args(interp, e));
            interp.ens_rewrite = saved;
            return r;
        }
        Ok(None) => {}
    }

    // No match: run the `-unknown` handler when configured.  The handler
    // gets (ensemble, subcommand, args...); its return value is a command
    // prefix used when the retry still doesn't find the subcommand.
    if let Some(handler) = def.unknown.clone() {
        let mut call: Vec<Value> = handler
            .iter()
            .map(|w| Value::from_str(w.as_str()))
            .collect();
        // The handler sees the ensemble's fully-qualified name (47.2:
        // `ns spong` at global passes `::ns` to `::ns::Magic`).
        let ens_display = if ens_key.starts_with("::") {
            ens_key.to_string()
        } else {
            qualify(interp.syms.borrow().get(interp.current_namespace), ens_key)
        };
        call.push(Value::from_str(&ens_display));
        call.push(Value::from_str(sub));
        call.extend(rest[1..].iter().cloned());
        // tclsh logs the handler invocation as a real frame: the call text
        // (argv joined) plus the `(ensemble unknown subcommand handler)` tag.
        let call_text = call
            .iter()
            .map(|v| v.as_str().to_string())
            .collect::<Vec<_>>()
            .join(" ");
        // D-39① ensstep 批：handler 调用本身也发改写形步事件（k_chain2
        // unknown-ok 钉形：`::ens::magic ::ens::u mul 20 22` 一步）。
        let handler_result = match ens_step_dispatch(interp, &call) {
            Err(e) if e.is_break() => {
                ens_tag_handler_error(
                    interp,
                    "unknown subcommand handler returned bad code: break",
                    &call_text,
                );
                return Err(Error::runtime(
                    "unknown subcommand handler returned bad code: break".to_string(),
                    ErrorCode::InvalidOp,
                ));
            }
            Err(e) if e.is_continue() => {
                ens_tag_handler_error(
                    interp,
                    "unknown subcommand handler returned bad code: continue",
                    &call_text,
                );
                return Err(Error::runtime(
                    "unknown subcommand handler returned bad code: continue".to_string(),
                    ErrorCode::InvalidOp,
                ));
            }
            Err(e) => {
                if interp.err_is_error(&e) {
                    if let Some(info) = interp.error_state.info_mut() {
                        let _ = write!(
                            info,
                            "\n    invoked from within\n\"{}\"\n    (ensemble unknown subcommand handler)",
                            call_text
                        );
                    }
                }
                return Err(e);
            }
            Ok(v) => v,
        };
        let prefix = match handler_result.as_list_strict() {
            Ok(p) => p,
            Err(e) => {
                // The handler's result must parse as a list; unparseable
                // results error here (47.6: `return "\{"` → unmatched
                // open brace).
                interp.error_state.set_err_info(Some(format!(
                    "{}\n    while parsing result of ensemble unknown subcommand handler",
                    e.message
                )));
                return Err(Error::Msg(e.message.to_string()));
            }
        };
        // Retry with the *refreshed* configuration: an unknown handler may
        // have changed -parameters (namespace-53.8/9), so the parameter
        // split and subcommand must be recomputed from the original words.
        let def2 = interp.cmd.ensemble_get(ens_key).cloned();
        let retry_def = def2.as_deref().unwrap_or(def);
        let words2 = &args[1..];
        let nparams2 = retry_def.parameters.len().min(words2.len());
        let (params2, rest2) = words2.split_at(nparams2);
        if let Some(sub2_val) = rest2.first() {
            let sub2 = sub2_val.as_str();
            match ens_resolve(interp, retry_def, sub2) {
                Err(e) => return Err(e),
                Ok(Some(impl_words)) => {
                    let mut call: Vec<Value> = impl_words
                        .iter()
                        .map(|w| Value::from_str(w.as_str()))
                        .collect();
                    call.extend(params2.iter().cloned());
                    call.extend(rest2[1..].iter().cloned());
                    return ens_step_dispatch(interp, &call);
                }
                Ok(None) => {}
            }
            if !prefix.is_empty() {
                let mut call: Vec<Value> = prefix;
                call.extend(params2.iter().cloned());
                call.extend(rest2[1..].iter().cloned());
                interp.enter_nested()?;
                let r = ens_step_dispatch(interp, &call);
                interp.leave_nested();
                return r;
            }
            return Err(ens_miss_error(interp, retry_def, sub2));
        }
        // No subcommand remains after the refreshed parameter split.
        if !prefix.is_empty() {
            let mut call: Vec<Value> = prefix;
            call.extend(params2.iter().cloned());
            interp.enter_nested()?;
            let r = ens_step_dispatch(interp, &call);
            interp.leave_nested();
            return r;
        }
        return Err(Error::wrong_args_with_usage(
            args[0].as_str(),
            2,
            args.len(),
            &ens_subcommand_usage(retry_def),
        ));
    }

    Err(ens_miss_error(interp, def, sub))
}

/// `namespace ensemble configure ensemble ?-option value ...?`
/// std family root（`::dict`/`::string`/…）→ 虚拟 ensemble 物化
/// （ARCH-TODO X10/nre-4.2，2026-12-09）：oracle 的 std 族根是真
/// ensemble（`namespace ensemble configure ::dict` 可读可写，tclsh 编译
/// 器对未重映射的 dict 走内联快路径——重映射即落 ensemble 分派）。
/// rtcl 同构：未配置时保持 Builtin 直分派（零开销），**首次 configure
/// 写**把族根物化为真 EnsembleDef（map = 子命令 → `::tcl::<fam>::<sub>`
/// ——这些 per-sub 命令已在册），facet 翻转 Ensemble 后分派走
/// `dispatch_ensemble`，随后的读取走既有 `cmd.ensembles` 面。
fn family_root_key(interp: &Interp, typed: &str) -> Option<String> {
    let (key, facet) = resolve_command_common(interp, typed)?;
    if facet != CmdFacet::Builtin {
        return None;
    }
    let leaf = key.rsplit("::").next()?;
    if ens_family_subs(leaf).is_some() {
        Some(key)
    } else {
        None
    }
}

/// Materialize the family-root virtual ensemble for `key` (`::dict` etc.):
/// inserts a real `EnsembleDef` whose map is the family's identity map
/// (`<sub> → ::tcl::<fam>::<sub>` — the per-sub commands are already
/// registered).  The builtin entry stays shadowed beneath the ensemble
/// facet (tclsh rename-shadow semantics); idempotent.
fn materialize_family_ensemble(interp: &mut Interp, key: &str) {
    let fam = key.rsplit("::").next().unwrap_or(key).to_string();
    let (subs, _) = match ens_family_subs(&fam) {
        Some(s) => s,
        None => return,
    };
    if interp.cmd.ensemble_contains(key) {
        return;
    }
    let ns = format!("::tcl::{}", fam);
    let map: Vec<(String, Vec<String>)> = subs
        .iter()
        .map(|s| (s.to_string(), vec![format!("{}::{}", ns, s)]))
        .collect();
    let mut def = crate::interp::EnsembleDef {
        namespace: ns,
        map: Vec::new(),
        map_vals: Vec::new(),
        prefixes: true,
        subcommands: None,
        unknown: None,
        parameters: Vec::new(),
    };
    def.set_map(map);
    interp.cmd.ensemble_insert(key.to_string(), Rc::new(def));
    interp.note_new_command(key);
    interp.invalidate(InvalidationReason::TableMutated);
}

fn ens_configure(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.is_empty() {
        return Err(Error::wrong_args_with_usage(
            "namespace ensemble configure",
            3,
            args.len() + 3,
            "cmdname ?-option value ...? ?arg ...?",
        ));
    }
    let typed = args[0].as_str().to_string();
    // The ensemble command name — or the name of its backing namespace
    // (45.1: `namespace ensemble configure ::ns` inside `ns` names the
    // namespace whose attached ensemble is meant).
    let key = match find_ensemble_key(interp, &typed).or_else(|| {
        let ns = if typed.starts_with("::") {
            normalise(&typed)
        } else if interp.syms.borrow().get(interp.current_namespace) == "::" {
            format!("::{}", typed)
        } else {
            qualify(interp.syms.borrow().get(interp.current_namespace), &typed)
        };
        interp
            .cmd
            .entries
            .iter()
            .filter_map(|(k, e)| e.as_ensemble().map(|d| (k, d)))
            .find(|(_, def)| def.namespace == ns)
            .map(|(k, _)| k.clone())
    }) {
        Some(k) => k,
        // std family root（::dict 等）：configure 写把虚拟 ensemble 物化
        // （X10）；此后读写走既有 cmd.ensembles 面。
        None => match family_root_key(interp, &typed) {
            Some(k) => {
                materialize_family_ensemble(interp, &k);
                k
            }
            None => {
                return Err(if command_exists(interp, &typed) {
                    Error::runtime(
                        format!("\"{}\" is not an ensemble command", typed),
                        ErrorCode::InvalidOp,
                    )
                } else {
                    Error::runtime(
                        format!("unknown command \"{}\"", typed),
                        ErrorCode::NotFound,
                    )
                });
            }
        },
    };
    // Commands that exist as procs/builtins/aliases but not ensembles.
    if args.len() == 1 {
        // Full option list, tclsh's fixed order.
        let def = interp.cmd.ensemble_get(&key).unwrap();
        let map_items: Vec<Value> = def
            .map
            .iter()
            .flat_map(|(k, words)| {
                let mut v = vec![Value::from_str(k)];
                v.push(Value::from_list(
                    &words
                        .iter()
                        .map(|w| Value::from_str(w.as_str()))
                        .collect::<Vec<_>>(),
                ));
                v
            })
            .collect();
        let unknown = Value::from_list(
            &def.unknown
                .as_ref()
                .map(|u| {
                    u.iter()
                        .map(|w| Value::from_str(w.as_str()))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default(),
        );
        let subcmds = Value::from_list(
            &def.subcommands
                .as_ref()
                .map(|u| {
                    u.iter()
                        .map(|w| Value::from_str(w.as_str()))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default(),
        );
        return Ok(Value::from_list(&[
            Value::from_str("-map"),
            Value::from_list(&map_items),
            Value::from_str("-namespace"),
            Value::from_str(&def.namespace),
            Value::from_str("-parameters"),
            Value::from_list(
                &def.parameters
                    .iter()
                    .map(|w| Value::from_str(w.as_str()))
                    .collect::<Vec<_>>(),
            ),
            Value::from_str("-prefixes"),
            Value::from_bool(def.prefixes),
            Value::from_str("-subcommands"),
            subcmds,
            Value::from_str("-unknown"),
            unknown,
        ]));
    }
    let mut i = 1;
    while i < args.len() {
        // Configure accepts the create options (plus get-only -namespace)
        // by exact name or unique prefix.
        let raw = args[i].as_str();
        let opt = {
            let mut pool: Vec<&'static str> = ENS_CREATE_OPTIONS.to_vec();
            pool.push("-namespace");
            match pool.iter().find(|o| **o == raw).copied().or_else(|| {
                let m: Vec<&'static str> = pool
                    .iter()
                    .copied()
                    .filter(|o| o.starts_with(raw))
                    .collect();
                if m.len() == 1 {
                    Some(m[0])
                } else {
                    None
                }
            }) {
                Some(o) => o,
                None => {
                    return Err(Error::runtime(
                        format!("bad option \"{}\": must be {}", raw, join_or(&pool)),
                        ErrorCode::InvalidOp,
                    ));
                }
            }
        };
        let get_only = opt == "-namespace";
        if i + 1 >= args.len() || get_only {
            // GET
            let def = interp.cmd.ensemble_get(&key).unwrap();
            return match opt {
                "-map" => {
                    let items: Vec<Value> = def
                        .map
                        .iter()
                        .flat_map(|(k, words)| {
                            let mut v = vec![Value::from_str(k)];
                            v.push(Value::from_list(
                                &words
                                    .iter()
                                    .map(|w| Value::from_str(w.as_str()))
                                    .collect::<Vec<_>>(),
                            ));
                            v
                        })
                        .collect();
                    Ok(Value::from_list(&items))
                }
                "-namespace" => Ok(Value::from_str(&def.namespace)),
                "-parameters" => Ok(Value::from_list(
                    &def.parameters
                        .iter()
                        .map(|w| Value::from_str(w.as_str()))
                        .collect::<Vec<_>>(),
                )),
                "-prefixes" => Ok(Value::from_bool(def.prefixes)),
                "-subcommands" => Ok(Value::from_list(
                    &def.subcommands
                        .as_ref()
                        .map(|u| {
                            u.iter()
                                .map(|w| Value::from_str(w.as_str()))
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default(),
                )),
                "-unknown" => Ok(Value::from_list(
                    &def.unknown
                        .as_ref()
                        .map(|u| {
                            u.iter()
                                .map(|w| Value::from_str(w.as_str()))
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default(),
                )),
                other => {
                    let mut list: Vec<&str> = ENS_CREATE_OPTIONS.to_vec();
                    list.push("-namespace");
                    Err(Error::runtime(
                        format!("bad option \"{}\": must be {}", other, join_or(&list)),
                        ErrorCode::InvalidOp,
                    ))
                }
            };
        }
        let val = &args[i + 1];
        match opt {
            "-map" => {
                let ns = interp.cmd.ensemble_get(&key).unwrap().namespace.clone();
                let parsed = parse_ens_map(interp, &ns, val)?;
                Rc::make_mut(interp.cmd.ensemble_get_mut(&key).unwrap()).set_map(parsed);
            }
            _ => {
                let def = Rc::make_mut(interp.cmd.ensemble_get_mut(&key).unwrap());
                match opt {
                    "-parameters" => {
                        def.parameters = val
                            .as_list()
                            .unwrap_or_default()
                            .iter()
                            .map(|s| s.as_str().to_string())
                            .collect();
                    }
                    "-prefixes" => def.prefixes = ens_bool(val, opt)?,
                    "-subcommands" => {
                        def.subcommands = Some(
                            val.as_list()
                                .unwrap_or_default()
                                .iter()
                                .map(|s| s.as_str().to_string())
                                .collect(),
                        );
                    }
                    "-unknown" => {
                        def.unknown = Some(
                            val.as_list()
                                .unwrap_or_default()
                                .iter()
                                .map(|s| s.as_str().to_string())
                                .collect(),
                        );
                    }
                    other => {
                        let mut list: Vec<&str> = ENS_CREATE_OPTIONS.to_vec();
                        list.push("-namespace");
                        return Err(Error::runtime(
                            format!("bad option \"{}\": must be {}", other, join_or(&list)),
                            ErrorCode::InvalidOp,
                        ));
                    }
                }
            }
        }
        interp.invalidate(InvalidationReason::TableMutated);
        i += 2;
    }
    Ok(Value::empty())
}

/// Does `name` resolve to any command (proc, builtin, alias) right now?
fn command_exists(interp: &Interp, name: &str) -> bool {
    lookup_command_key(interp, name).is_some()
}

// ── helper functions ───────────────────────────────────────────────────

/// Qualify a name relative to a namespace and normalise the result
/// (collapsing runs of `:` and ensuring the leading `::`).
pub(crate) fn qualify(ns: &str, name: &str) -> String {
    let joined = if name.starts_with("::") {
        name.to_string()
    } else if ns == "::" {
        format!("::{}", name)
    } else {
        format!("{}::{}", ns, name)
    };
    normalise(&joined)
}

/// Normalise a fully-qualified name — collapse runs of two or more colons
/// into a single `::` separator and ensure the result starts with `::`.
/// Single colons are ordinary name characters (`a:b` stays one component).
pub(crate) fn normalise(name: &str) -> String {
    let bytes = name.as_bytes();
    let mut parts: Vec<&str> = Vec::new();
    let mut start = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b':' {
            let mut j = i;
            while j < bytes.len() && bytes[j] == b':' {
                j += 1;
            }
            if j - i >= 2 {
                // a run of >=2 colons is the separator
                if i > start {
                    parts.push(&name[start..i]);
                }
                start = j;
            }
            i = j;
        } else {
            i += 1;
        }
    }
    if start < bytes.len() {
        parts.push(&name[start..]);
    }
    if parts.is_empty() {
        return "::".to_string();
    }
    format!("::{}", parts.join("::"))
}

/// Parent namespace of a `::`-qualified name (`::a::b` → `::a`,
/// `::a` → `::`).
pub(crate) fn parent_of(ns: &str) -> String {
    match ns.rfind("::") {
        Some(0) => "::".to_string(),
        Some(i) => ns[..i].to_string(),
        None => "::".to_string(),
    }
}

/// Prefix under which the direct children of `ns` are registered.
fn ns_child_prefix(ns: &str) -> String {
    if ns == "::" {
        "::".to_string()
    } else {
        format!("{}::", ns)
    }
}

/// 变量/命令**解析面**的名字分段（tclsh TclGetNamespaceForQualName
/// 8.6.17，源码 + 双端实测钉死）：分隔符 = `::` 起的**整串冒号**
/// （后续单冒号一并吞掉——`a::::b` → `("a", "b")`）；尾段不以 `::`
/// 串结尾（含**单冒号结尾**）→ 整段是 simple name（`a::b:` →
/// `("a", "b:")`）；以 `::` 串结尾 → 尾段是 ns 部件、名字为**空串**
/// （`t4:::` / `t4::` → `("t4", "")`——空名变量的绝对形，`info vars`
/// 列表里的 `{}` 条目）。与命令层 `split_colon_pair`（8917651）同一
/// 冒号串规则、不同消费形：本函数保留空尾段，供变量键 `ns::`+尾段
/// 结构拼接（trv_p11 ①②）。
pub(crate) fn split_ns_tail(rest: &str) -> (&str, &str) {
    let b = rest.as_bytes();
    let mut i = 0usize;
    let mut run_start: Option<usize> = None;
    while i + 1 < b.len() {
        if b[i] == b':' && b[i + 1] == b':' {
            let mut j = i + 2;
            while j < b.len() && b[j] == b':' {
                j += 1;
            }
            run_start = Some(i);
            i = j;
            if j >= b.len() {
                break;
            }
        } else {
            i += 1;
        }
    }
    match run_start {
        None => ("", rest),
        Some(run_start) => {
            let mut j = run_start + 2;
            while j < b.len() && b[j] == b':' {
                j += 1;
            }
            if j >= b.len() {
                // 尾部整串冒号：ns 部件 + 空名。
                (&rest[..run_start], "")
            } else {
                (&rest[..run_start], &rest[j..])
            }
        }
    }
}

/// `(quals, tail)` → 全局变量表键：quals 归一化为 ns 路径（内部冒号
/// 串收敛、无尾段可吞），全局 ns 的键 = 名字本身（无 `::` 前缀），
/// 其余 = `ns 路径::` + tail **逐字**（tail 含单冒号/为空串都原样）。
pub(crate) fn join_var_key(quals: &str, tail: &str) -> String {
    let n = normalise(quals);
    let s = n.strip_prefix("::").unwrap_or(&n);
    if s.is_empty() {
        tail.to_string()
    } else {
        format!("{}::{}", s, tail)
    }
}

/// 数组元素名感知的变量键 canonical 化：`a::b(p::q)` 的 ns/尾分段只
/// 作用于 base，括号内元素键**逐字**保留（tclsh
/// TclGetNamespaceForQualName 对元素部分不做 ns 限定解析——
/// `::tcl::OptDesc(::safe::interpIC)` 读侧钉形，safe-Opt 链 N1
/// 2026-12-14）。非元素形同 [`join_var_key`] 组合 [`split_ns_tail`]。
pub(crate) fn split_ns_tail_elem(name: &str) -> String {
    match crate::interp::util::split_array_ref(name) {
        Some((base, elem)) => {
            let (quals, tail) = split_ns_tail(base);
            format!("{}({})", join_var_key(quals, tail), elem)
        }
        None => {
            let (quals, tail) = split_ns_tail(name);
            join_var_key(quals, tail)
        }
    }
}

/// Split at the final run of colons: `(qualifiers, tail)`.  tclsh walks
/// back over the whole run — `a::::b` → `("a", "b")`,
/// `:::x::y:::` → `(":::x::y", "")`.
fn split_colon_run(name: &str) -> (&str, &str) {
    match name.rfind(':') {
        None => ("", name),
        Some(e) => {
            let bytes = name.as_bytes();
            let mut s = e;
            while s > 0 && bytes[s - 1] == b':' {
                s -= 1;
            }
            (&name[..s], &name[e + 1..])
        }
    }
}

/// Qualifiers part of a name (see [`split_colon_run`]).
fn ns_qualifiers_str(name: &str) -> &str {
    split_colon_run(name).0
}

/// Tail part of a name (see [`split_colon_run`]).
fn ns_tail_str(name: &str) -> &str {
    split_colon_run(name).1
}

/// Return the parent namespace of a fully-qualified namespace.
pub(crate) fn parent_ns(ns: &str) -> String {
    let q = ns_qualifiers_str(ns);
    if q.is_empty() {
        "::".to_string()
    } else {
        q.to_string()
    }
}

/// wrong-args 的作用域内即席渲染（ARCH-TODO D2：原 Display take 副作用
/// 面的替代）。rewrite 在席且 objc 达标 → 头改写为根 ensemble 调用词；
/// objc < inserted → 放弃改写（oracle tclIndexObj.c "Otherwise it just
/// gets too complicated"——ens3-C 钉形：-parameters ensemble 的 0 参
/// proc 回原名；状态留待作用域出口 restore）；其余 wrong-args 形常
/// 规渲染，非 wrong-args 原样返回。
pub(crate) fn render_ens_wrong_args(interp: &Interp, e: Error) -> Error {
    let is_wrong_args = match &e {
        Error::WrongNumArgs { .. } => true,
        Error::WrongArgsMsg(m) => m.starts_with("wrong # args: should be \""),
        _ => false,
    };
    if !is_wrong_args {
        return e;
    }
    match e {
        Error::WrongNumArgs {
            command,
            expected,
            actual,
            usage,
        } => {
            if let Some(rw) = interp.ens_rewrite.as_ref() {
                if actual < rw.inserted {
                    // 状态留给出口 restore——落回常规渲染。
                    return Error::wrong_args_plain(&command, expected, &usage);
                }
                let head = Error::ens_rewrite_head(rw);
                return Error::WrongArgsMsg(match usage {
                    Some(u) if u.is_empty() => {
                        format!("wrong # args: should be \"{head}\"")
                    }
                    Some(u) => format!("wrong # args: should be \"{head} {u}\""),
                    None => format!("wrong # args: should be \"{head} {expected} args\""),
                });
            }
            Error::wrong_args_plain(&command, expected, &usage)
        }
        Error::WrongArgsMsg(m) => {
            // Builtins pre-render the tail (`string is class ...`); the
            // ensemble prefix replaces the first `inserted` target words
            // with the rewritten source head.
            let Some(rw) = interp.ens_rewrite.as_ref() else {
                return Error::WrongArgsMsg(m);
            };
            const PREFIX: &str = "wrong # args: should be \"";
            let Some(body_start) = m.strip_prefix(PREFIX).map(str::len).map(|_| PREFIX.len())
            else {
                return Error::WrongArgsMsg(m);
            };
            if !m.ends_with('"') || m.len() <= body_start {
                return Error::WrongArgsMsg(m);
            }
            let body = &m[body_start..m.len() - 1];
            let head = Error::ens_rewrite_head(rw);
            // 双子句形（`... ?numChars?" or "...`——read/socket 族）：每
            // 子句独立改写（oracle INTER_ALTERNATE_WRONG_ARGS 两次
            // Tcl_WrongNumArgs 同在 rewrite 之下——两子句头同源）。
            let msg = if body.contains("\" or \"") {
                let parts: Vec<String> = body
                    .split("\" or \"")
                    .map(|clause| rewrite_wrong_args_clause(clause, rw, &head))
                    .collect();
                format!("{PREFIX}{}\"", parts.join("\" or \""))
            } else {
                format!("{PREFIX}{}\"", rewrite_wrong_args_clause(body, rw, &head))
            };
            Error::WrongArgsMsg(msg)
        }
        // ns_split 转发器族的预渲染面原样通过。
        other => other,
    }
}

/// 单子句 usage 体改写（render_ens_wrong_args 的 WrongArgsMsg 臂单源）：
///   * 头已终形（体以 rewrite 头 + 词界开头——ns_split 转发器/站点
///     chan_usage_head 单源已把头写成调用名）：原样放行。尾空格 =
///     C 面 message="" 非 NULL 的字节形（chan pipe / encoding user
///     钉形），不得剥离；
///   * 体整体不足 inserted 个元素（目标命令名 + 裸空白尾，如
///     ensemble→`::tcl::chan::pipe`）：头替换全体目标词，裸空白尾
///     随头逐字节保留；
///   * 常规：头替换前 inserted 个元素（span 起点即元素内容起点，无
///     前导空白），余段原样拼接。
fn rewrite_wrong_args_clause(body: &str, rw: &crate::error::EnsRewrite, head: &str) -> String {
    if body == head
        || (body.len() > head.len()
            && body.starts_with(head)
            && body.as_bytes()[head.len()] == b' ')
    {
        return body.to_string();
    }
    let tail_start = if rw.inserted == 0 {
        0
    } else {
        match rtcl_parser::scan::list_element_byte_span(body, rw.inserted) {
            Some((start, _)) => start,
            None => body.trim_end().len(),
        }
    };
    let tail = &body[tail_start..];
    if tail.is_empty() {
        head.to_string()
    } else if tail
        .bytes()
        .all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
    {
        format!("{head}{tail}")
    } else {
        format!("{head} {tail}")
    }
}

/// 命令解析的**公共核**（ARCH-TODO §5 step-1，2026-12-06）：单一臂
/// 序 = Tcl 解析律（namespace.n NAME RESOLUTION）：
///   ① 当前 ns 限定（qualify 归一 colon-runs / 前缀）
///   ② namespace path 走查（当前 ns → path → 全局）
///   ③ 全局裸键（内建/全局 proc 键未限定）
///   ④ 相对限定 `foo::p` → `::foo::p`
///   ⑤ abs-simple 裸键（`::pp` / `::set` 形）
/// 每级探四表（procs / import_aliases / ensembles / commands）。
/// 委托方：[`lookup_command_key`]（origin/which/import 臂——裸键回
/// `::` 形显示契约）、[`resolve_command_key`]（rename——键按注册原
/// 形）。dispatch 热路径链（eval.rs）臂序已与本序对齐（A2 止血），
/// §5-step-2 统一表落地后同源化。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CmdFacet {
    Proc,
    Alias,
    Ensemble,
    /// OO 对象/类命令（X5）：`info cmdtype` = `object` 族。
    Object,
    Builtin,
}

pub(crate) fn command_facet_of(interp: &Interp, key: &str) -> Option<CmdFacet> {
    // X4 物理合并：单条目 facet 即身份（原五表探查链随合并退役——
    // 探查序 Proc>Alias>Ensemble>Object>Builtin 由单条目构造性保证）。
    match interp.cmd.entry_get(key) {
        Some(crate::interp::cmd_table::CmdEntry::Proc(_)) => Some(CmdFacet::Proc),
        Some(crate::interp::cmd_table::CmdEntry::Alias(_)) => Some(CmdFacet::Alias),
        Some(crate::interp::cmd_table::CmdEntry::Ensemble(_)) => Some(CmdFacet::Ensemble),
        Some(crate::interp::cmd_table::CmdEntry::Object(_)) => Some(CmdFacet::Object),
        Some(crate::interp::cmd_table::CmdEntry::Builtin(_)) => Some(CmdFacet::Builtin),
        None => None,
    }
}

pub(crate) fn resolve_command_common(interp: &Interp, name: &str) -> Option<(String, CmdFacet)> {
    let cur = interp
        .syms
        .borrow()
        .get(interp.current_namespace)
        .to_string();
    if std::env::var_os("RTCL_X12_DBG").is_some() && name.contains("foo") {
        let al = interp.cmd.alias_contains("::foo::after");
        let al2 = interp.cmd.alias_contains("foo::after");
        eprintln!(
            "X12DBG resolve name={} cur={} al-fq={} al-bare={}",
            name, cur, al, al2
        );
    }
    let cur_is_global = cur == "::";
    let simple = !name.contains("::");
    // ① 当前 ns 限定名（::-prefixed 名经 qualify 归一后同探——
    //    colon-runs（`p1:::g` → `::p1::g`）由此覆盖）。全局裸名跳过
    //    （限定形探测在 ③ 双形臂——热路径（全局内建直调）零分配）。
    if !cur_is_global || !simple {
        let qualified = qualify(&cur, name);
        if let Some(f) = command_facet_of(interp, &qualified) {
            return Some((qualified, f));
        }
        // 双形探测（别名注册键 = 调用拼写原样—— 注册 nn::al，限定解析 ::nn::al 双探；oo616 钉形）。
        let alt = qualified.trim_start_matches("::").to_string();
        if alt != qualified {
            if let Some(f) = command_facet_of(interp, &alt) {
                return Some((alt, f));
            }
        }
    }
    // ①′ 全局命名空间的裸名：current namespace 就是 `::`，它的命令
    //     优先于 namespace path（oracle 钉形：全局 p + ::z::p +
    //     `namespace path ::z` 时调用/rename 都命中全局 p，z::p 原样）。
    //     path 只补充全局缺失的名字。
    if cur_is_global && simple {
        if let Some(f) = command_facet_of(interp, name) {
            return Some((name.to_string(), f));
        }
    }
    // ② namespace path 走查。非全局命名空间次序：current ns 限定名
    //    （①）→ path → 全局裸键；全局语境已在 ①′ 先探本地裸键。
    if !interp.ns.ns_command_path.is_empty() {
        if let Some(path) = interp.ns.ns_command_path.get(&cur) {
            for ns in path {
                // `::` is a path entry meaning the global namespace: the
                // qualified join must be `::name`, not `::::name`.
                let q = qualify(ns, name);
                if let Some(f) = command_facet_of(interp, &q) {
                    return Some((q, f));
                }
            }
        }
    }
    // ③ 全局回退**双形 facet 分组**（§5 step-2 同源化，2026-12-06；
    //    X4 合并后 facet 分组退化为单表双形探测——facet 即条目身份）：
    //    · `::set` 影子案（oracle：`proc ::set` 即替换内建）由单条目
    //      覆写律承担（proc 定义摘同键内建——proc.rs 定义咽喉）；
    //    · `::` 字面形键（`proc ::ghist`）的**裸调用**从非全局 ns
    //      解析（oracle 钉形：origin/which/rename 双返 ::ghist——
    //      step-1 冷核曾漏，分发面旧 ⑧ 臂独有——矩阵探针第 10 段）。
    if let Some(f) = command_facet_of(interp, name) {
        return Some((name.to_string(), f));
    }
    if !name.starts_with("::") {
        let alt = format!("::{}", name);
        if let Some(f) = command_facet_of(interp, &alt) {
            return Some((alt, f));
        }
    }
    // ④ 相对限定 `foo::p` → `::foo::p`（ensemble `-command ::foo`
    //    改名 `foo` 形）。
    if !name.starts_with("::") && name.contains("::") {
        let q = format!("::{}", name);
        if let Some(f) = command_facet_of(interp, &q) {
            return Some((q, f));
        }
    }
    // ⑤ abs-simple 裸键（`::pp` / `::set` → 全局裸键；oracle 钉形：
    //    origin/which 双返 ::形，rename 迁裸键）。前导冒号串全剥
    //    （`:::set` → `set`——分发面旧 abs-simple 臂同律，colon-runs
    //    归一）。
    if name.starts_with("::") {
        let bare = name.trim_start_matches(':');
        if !bare.is_empty() && !bare.contains("::") {
            if let Some(f) = command_facet_of(interp, bare) {
                return Some((bare.to_string(), f));
            }
        }
    }
    None
}

/// Resolve a command name (relative or `::`-qualified) to its registered
/// key: procs are stored fully qualified, builtins unqualified.  Returns
/// the *alias* key when the name is an import alias.
/// 契约（§5 step-1）：恒回 **::-限定键**（显示面）——公共核的裸键解
/// （abs-simple/全局裸键）在此回 `::` 形；alias 键交
/// [`origin_of`] 跟链。
pub(crate) fn lookup_command_key(interp: &Interp, name: &str) -> Option<String> {
    let (key, _facet) = resolve_command_common(interp, name)?;
    if key.starts_with("::") {
        Some(key)
    } else {
        Some(format!("::{}", key))
    }
}

/// Follow the import-alias chain from a command name to the fully
/// qualified name of the original command.
pub(crate) fn origin_of(interp: &Interp, name: &str) -> Option<String> {
    let mut key = lookup_command_key(interp, name)?;
    while let Some(next) = interp.cmd.alias_get(&key) {
        key = next.clone();
    }
    // X13/timer-10.1（oracle 钉形 2026-12-07）：namespace origin 恒
    // **全限定**返回——import 链终点若为裸键（import 存储原点 =
    // 注册裸形）限定化（foo::after 的 origin = ::after 非 after）。
    if !key.starts_with("::") {
        key = format!("::{}", key);
    }
    Some(key)
}

/// Ensure that a namespace and all its ancestors exist in the namespace
/// table (delegates to [`Interp::ensure_ns_path`], which also logs the
/// creation order for the `namespace children` replay).
pub(crate) fn ensure_namespace(interp: &mut Interp, qualified: &str) {
    interp.ensure_ns_path(qualified);
}

#[cfg(test)]
mod tests {
    use crate::interp::Interp;

    fn eval(script: &str) -> String {
        let mut interp = Interp::new();
        interp.eval(script).unwrap().as_str().to_string()
    }

    #[test]
    fn global_command_precedes_namespace_path() {
        // The current namespace (here `::`) wins over `namespace path`;
        // path entries only supply names the current namespace lacks.
        assert_eq!(
            eval(
                "proc p {} { return globalp }
                 namespace eval z { proc p {} { return pathp } }
                 namespace path ::z
                 p"
            ),
            "globalp"
        );
        assert_eq!(
            eval(
                "namespace eval z { proc q {} { return pathq } }
                 namespace path ::z
                 q"
            ),
            "pathq"
        );
    }

    /// X-nsupvar-frame（oracle tnu2 钉形 2026-12-09）：proc 帧内的
    /// `namespace upvar` 必须让位帧局部槽（degrade_frame_link——
    /// `variable` 命令同律）。缺位时写落槽、读走链 → `set y 5` 后
    /// `set y` 报 no such variable 的二元分裂（io-44.6 refchan
    /// watch/post 的 namespace upvar c_$chan 全链依赖此律）。
    #[test]
    fn ns_upvar_frame_degrades_slot() {
        assert_eq!(
            eval(
                "proc p1 {} {\n\
                 namespace eval c9 {}\n\
                 namespace upvar c9 x y\n\
                 set y 5\n\
                 set y\n\
                 }\n\
                 list [p1] [namespace eval c9 {set x}]"
            ),
            "5 5"
        );
        assert_eq!(
            eval(
                "namespace eval cA {variable w 7}\n\
                 proc p2 {} { namespace upvar ::cA w ww ; set ww 8 ; set ww }\n\
                 list [p2] [set ::cA::w]"
            ),
            "8 8"
        );
    }

    fn eval_err(script: &str) -> String {
        let mut interp = Interp::new();
        interp.eval(script).unwrap_err().to_string()
    }

    // -- namespace variables share one flat key space with globals
    //    (tclsh 8.6.17: `variable v` in `namespace eval n` stores n::v,
    //    and `set ::n::v` from anywhere resolves to the same slot) --

    #[test]
    fn test_ns_variable_readable_as_qualified_global() {
        assert_eq!(eval("namespace eval n { variable v 5 }; set ::n::v"), "5");
    }

    #[test]
    fn test_ns_variable_readable_from_ns_scope() {
        assert_eq!(
            eval("namespace eval n { variable v 5 }; namespace eval n { set ::n::v }"),
            "5"
        );
    }

    #[test]
    fn test_ns_delete_removes_ns_variables() {
        assert_eq!(
            eval("namespace eval n { variable w 6 }; namespace delete n; info exists ::n::w"),
            "0"
        );
    }

    #[test]
    fn test_ns_which_finds_ns_variable() {
        assert_eq!(
            eval("namespace eval m { variable v 7 }; namespace which -variable ::m::v"),
            "::m::v"
        );
    }

    #[test]
    fn test_ns_which_finds_declared_but_unset_variable() {
        // tclsh 8.6.17: a bare `variable x` registers the name in the
        // namespace's variable table — `namespace which -variable` resolves
        // it even though `info exists` is still 0.
        assert_eq!(
            eval("namespace eval n { variable martha; namespace which -variable martha }"),
            "::n::martha"
        );
    }
    // -- procs execute in their definition namespace (tclsh 8.6.17) --

    #[test]
    fn test_proc_runs_in_definition_namespace() {
        assert_eq!(
            eval("namespace eval foo {proc p {} {namespace current}}; foo::p"),
            "::foo"
        );
    }

    // -- Tcl scoping: a proc frame sees ONLY locals, upvar/variable links,
    //    and `::`-qualified names.  No fallback to the definition
    //    namespace's variables or to globals (tclsh 8.6.17: both
    //    `proc foo::p {} {return $v}` and `proc p {} {return $x}` raise
    //    "can't read" even with `variable v` / `set x` visible outside) --

    #[test]
    fn test_proc_cannot_read_global_without_declaration() {
        let mut interp = Interp::new();
        interp.eval("set x 40; proc p {} {return $x}").unwrap();
        let err = interp.eval("p").unwrap_err().to_string();
        assert!(err.contains("can't read \"x\""), "{err}");
    }

    #[test]
    fn test_proc_cannot_read_ns_variable_without_declaration() {
        let mut interp = Interp::new();
        interp
            .eval("namespace eval foo {variable v 5}; proc foo::p {} {return $v}")
            .unwrap();
        let err = interp.eval("foo::p").unwrap_err().to_string();
        assert!(err.contains("can't read \"v\""), "{err}");
    }

    #[test]
    fn test_proc_variable_declaration_links_ns_var() {
        assert_eq!(
            eval(
                "namespace eval foo {variable v 5}; proc foo::p {} {variable v; return $v}; foo::p"
            ),
            "5"
        );
    }

    #[test]
    fn test_qualified_proc_callable_unqualified() {
        assert_eq!(
            eval("namespace eval foo {proc p {} {return 42}}; foo::p"),
            "42"
        );
    }

    #[test]
    fn test_proc_at_global_sees_definition_ns_qualified() {
        // tclsh: `proc test_ns_basic::cmd` defined at global scope runs in
        // ::test_ns_basic — the definition namespace always renders with a
        // leading `::`.
        assert_eq!(
            eval("namespace eval test_ns_basic {}; proc test_ns_basic::cmd {} {namespace current}; test_ns_basic::cmd"),
            "::test_ns_basic"
        );
    }

    // -- namespace existence validation (tclsh 8.6.17: relative names
    //    report the context ns, absolute names the bare form) --

    #[test]
    fn test_ns_children_parent_inscope_require_existing() {
        assert_eq!(
            eval_err("namespace children xyzzy"),
            "namespace \"xyzzy\" not found in \"::\""
        );
        assert_eq!(
            eval_err("namespace parent xyzzy"),
            "namespace \"xyzzy\" not found in \"::\""
        );
        assert_eq!(
            eval_err("namespace inscope xyzzy {set a 1}"),
            "namespace \"xyzzy\" not found in \"::\""
        );
        assert_eq!(
            eval_err("namespace children ::xyzzy"),
            "namespace \"::xyzzy\" not found"
        );
    }

    #[test]
    fn test_ns_code_builds_inscope_list() {
        // tclsh: namespace code works even for nonexistent namespaces and
        // renders as a proper Tcl list (multi-word args get braced).
        assert_eq!(
            eval("namespace code xyzzy::sub"),
            "::namespace inscope :: xyzzy::sub"
        );
        assert_eq!(
            eval("namespace code {a b c}"),
            "::namespace inscope :: {a b c}"
        );
    }

    // -- colon-run collapse (tclsh 8.6.17: `:::a::::b` == `::a::b`) --

    #[test]
    fn test_colon_run_collapse() {
        assert_eq!(eval("namespace eval :::m1::: {namespace current}"), "::m1");
        assert_eq!(
            eval("namespace eval :::tnsB::::foo {namespace current}"),
            "::tnsB::foo"
        );
        assert_eq!(eval("namespace eval m1 {}; namespace exists :::m1:::"), "1");
        // Colon runs collapse for NAMESPACES, but `variable` still demands
        // an existing parent (tclsh 8.6.17: `variable w:::x 9` in q errors
        // `can't define "w:::x": parent namespace doesn't exist`).
        assert_eq!(
            eval_err("namespace eval q {variable w:::x 9}"),
            "can't define \"w:::x\": parent namespace doesn't exist"
        );
        assert_eq!(eval("namespace tail a::::b"), "b");
        assert_eq!(eval("namespace qualifiers a::::b"), "a");
        assert_eq!(eval("namespace qualifiers :::x::y:::"), ":::x::y");
        assert_eq!(eval("namespace tail :::x::y:::"), "");
        assert_eq!(eval("namespace qualifiers ::"), "");
    }

    // -- import/forget/origin (tclsh 8.6.17) --

    #[test]
    fn test_import_alias_dispatches_to_origin_body() {
        assert_eq!(
            eval(
                r#"
                namespace eval e1 { namespace export c1; proc c1 {} {namespace current} }
                namespace eval e2 { namespace import ::e1::c1 }
                list [e2::c1] [namespace origin e2::c1] [info commands ::e2::*]
            "#,
            ),
            "::e1 ::e1::c1 ::e2::c1"
        );
    }

    #[test]
    fn test_import_sees_redefined_origin() {
        assert_eq!(
            eval(
                r#"
                namespace eval e1 { namespace export cmd; proc cmd {} {return old} }
                namespace eval e2 { namespace import ::e1::cmd }
                proc e1::cmd {} {return new}
                e2::cmd
            "#,
            ),
            "new"
        );
    }

    #[test]
    fn test_import_errors() {
        assert_eq!(eval_err("namespace import {}"), "empty import pattern");
        assert_eq!(
            eval_err("namespace import fred::x"),
            "unknown namespace in import pattern \"fred::x\""
        );
        assert_eq!(
            eval_err("namespace eval t {namespace import ::t::puts}"),
            "import pattern \"::t::puts\" tries to import from namespace \"t\" into itself"
        );
        // only exported commands are imported; non-matching is silent
        assert_eq!(
            eval(
                "namespace eval s1 {proc c2 {} {}}; namespace eval s2 {namespace import ::s1::c2}; info commands ::s2::*"
            ),
            ""
        );
    }

    #[test]
    fn test_forget_removes_matching_imports() {
        assert_eq!(
            eval(
                r#"
                namespace eval e1 {namespace export c*; proc c1 {} {}; proc c2 {} {}}
                namespace eval e2 {namespace import ::e1::c*; namespace forget ::e1::c1}
                info commands ::e2::*
            "#,
            ),
            "::e2::c2"
        );
    }

    #[test]
    fn test_import_conflict() {
        assert_eq!(
            eval_err(
                "namespace eval e1 {namespace export c1; proc c1 {} {}}; \
                 namespace eval e2 {proc c1 {} {}}; \
                 namespace eval e2 {namespace import ::e1::c1}",
            ),
            "can't import command \"c1\": already exists"
        );
    }

    #[test]
    fn test_parent_of_global_is_empty() {
        assert_eq!(eval("namespace parent"), "");
        assert_eq!(eval("namespace parent ::"), "");
    }

    #[test]
    fn test_delete_unknown_message_and_global_teardown() {
        assert_eq!(
            eval_err("namespace delete ::nope"),
            "unknown namespace \"::nope\" in namespace delete command"
        );
        assert_eq!(
            eval_err("namespace delete nosuch"),
            "unknown namespace \"nosuch\" in namespace delete command"
        );
        // Tcl 9.1 (`basic-10.1`): `namespace delete ::` tears down the global
        // namespace and its commands (`set` becomes invalid).
        assert_eq!(
            eval_err("set x 5; namespace delete ::; set x"),
            "invalid command name \"set\""
        );
    }

    #[test]
    fn test_subcommand_abbreviation_and_errors() {
        assert_eq!(eval("namespace ch :: nosuch_*"), "");
        assert_eq!(
            eval_err("namespace zz"),
            "unknown or ambiguous subcommand \"zz\": must be children, code, current, delete, ensemble, eval, exists, export, forget, import, inscope, origin, parent, path, qualifiers, tail, unknown, upvar, or which"
        );
        assert_eq!(
            eval_err("namespace c"),
            "unknown or ambiguous subcommand \"c\": must be children, code, or current"
        );
        assert_eq!(
            eval_err("namespace"),
            "wrong # args: should be \"namespace subcommand ?arg ...?\""
        );
    }

    #[test]
    fn test_unknown_handler_get_set() {
        assert_eq!(eval("namespace unknown"), "::unknown");
        assert_eq!(eval("namespace eval t {namespace unknown}"), "");
        assert_eq!(
            eval("namespace unknown myhandler; namespace unknown"),
            "myhandler"
        );
        assert_eq!(
            eval("namespace eval t {namespace unknown myh}; namespace eval t {namespace unknown}"),
            "myh"
        );
    }

    #[test]
    fn test_qualified_builtin_command() {
        assert_eq!(eval("::set x 7; ::set x"), "7");
        assert_eq!(eval("::list 1 2 3"), "1 2 3");
    }
}
