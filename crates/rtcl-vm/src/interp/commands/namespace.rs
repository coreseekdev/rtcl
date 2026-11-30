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
use crate::interp::Interp;
use crate::interp::Rc;
use crate::interp::commands::proc::move_alias_origins;
use crate::value::Value;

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
    "children", "code", "current", "delete", "ensemble", "eval", "exists",
    "export", "forget", "import", "inscope", "origin", "parent", "path",
    "qualifiers", "tail", "unknown", "upvar", "which",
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
    let candidates: &[&str] = if matches.is_empty() { &NS_SUBCOMMANDS } else { &matches };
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
            "namespace", 2, args.len(),
            "subcommand ?arg ...?",
        ));
    }
    let subcmd = resolve_subcmd(args[1].as_str())?;
    match subcmd {
        "children"   => ns_children(interp, args),
        "code"       => ns_code(interp, args),
        "current"    => ns_current(interp, args),
        "delete"     => ns_delete(interp, args),
        "ensemble"   => ns_ensemble(interp, args),
        "eval"       => ns_eval(interp, args),
        "exists"     => ns_exists(interp, args),
        "export"     => ns_export(interp, args),
        "forget"     => ns_forget(interp, args),
        "import"     => ns_import(interp, args),
        "inscope"    => ns_inscope(interp, args),
        "origin"     => ns_origin(interp, args),
        "parent"     => ns_parent(interp, args),
        "path"       => ns_path(interp, args),
        "qualifiers" => ns_qualifiers(args),
        "tail"       => ns_tail(args),
        "unknown"    => ns_unknown(interp, args),
        "upvar"      => ns_upvar(interp, args),
        "which"      => ns_which(interp, args),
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
pub(crate) fn resolve_var_link(interp: &mut Interp, ns: &str, raw_name: &str) -> (Rc<str>, Rc<str>) {
    const VAR_LINK_CACHE_MAX: usize = 1024;
    {
        let memo = interp.var_link_cache.get(ns);
        if let Some((q, np)) = memo.and_then(|inner| inner.get(raw_name)) {
            // `Rc`-valued memo: a hit is two refcount bumps, no text
            // copies — the prelink loop runs this for every link name of
            // every method call.
            return (Rc::clone(q), Rc::clone(np));
        }
    }
    let qualified = if raw_name.is_empty() {
        if ns == "::" {
            String::new()
        } else {
            var_key(&format!("{}::", ns))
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
            ns.to_string()
        } else {
            qualify(ns, quals)
        };
        let base = ns_path.strip_prefix("::").unwrap_or(&ns_path);
        if base.is_empty() {
            tail.to_string()
        } else {
            format!("{}::{}", base, tail)
        }
    };
    let ns_part = if raw_name.is_empty() {
        ns.to_string()
    } else {
        // 名字的宿主 ns：分段 quals 的路径并入当前 ns（与键的拼接同一
        // 分段——旧 parent_of 走 normalise 的整名归一，尾串/单冒号形
        // 畸变）。
        let (quals, _) = split_ns_tail(raw_name);
        if quals.is_empty() {
            ns.to_string()
        } else {
            qualify(ns, quals)
        }
    };
    if interp.var_link_cache.len() >= VAR_LINK_CACHE_MAX {
        interp.var_link_cache.clear();
    }
    let qrc: Rc<str> = Rc::from(qualified.as_str());
    let nprc: Rc<str> = Rc::from(ns_part.as_str());
    const VAR_LINK_NS_MAX: usize = 256;
    let inner = interp.var_link_cache.entry(ns.to_string()).or_default();
    if inner.len() >= VAR_LINK_NS_MAX {
        // Per-namespace bound: the outer map is capped at 1024 namespaces,
        // but a script can declare unbounded distinct names in one ns.
        inner.clear();
    }
    inner.insert(raw_name.to_string(), (Rc::clone(&qrc), Rc::clone(&nprc)));
    (qrc, nprc)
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
        let (qualified, ns_part) = resolve_var_link(interp, ns.as_ref(), raw_name);
        if &*ns_part != "::" && !interp.namespaces.contains_key(&*ns_part) {
            // 自删体帧窗口（namespace delete [namespace current] 后）：
            // `variable` 声明落进**垂死**的当前 ns——oracle 静默接受
            // （n8 tst3 钉形：不报错、随体消亡）；其他缺失 ns 仍报。
            if ns_part.as_ref() != interp.current_namespace.as_ref() {
                crate::interp::commands::list::set_error_code(
                    interp,
                    &format!("TCL LOOKUP VARNAME {}", raw_name),
                );
                return Err(Error::runtime(
                    format!(
                        "can't define \"{}\": parent namespace doesn't exist",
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
            interp.global_insert(qualified.to_string(), val);
            i += 2;
            Some(args[i - 1].clone())
        } else {
            i += 1;
            None
        };

        // Register the name in the OWNING namespace's variable table.
        if let Some(info) = interp.namespaces.get_mut(&*ns_part) {
            info.variables.insert(qualified.to_string());
        }

        // If we're inside a proc, create an upvar link from the local
        // name to the namespace-qualified global name.  An initial value
        // also seeds a real local: the tclsh link is a refcounted shared
        // Var, so the local keeps the value even if the namespace (and its
        // variable) is deleted while the proc runs (46.8).
        if interp.var_frame_idx().is_none() {
            // At eval level tclsh's `variable` links the ns-eval varFrame
            // to the namespace Var: the variable stays readable for the
            // rest of the body even if the namespace deletes itself
            // (var-1.16/1.17).  Model the link as a bare-name redirect +
            // keep-alive marker (dropped when this `namespace eval`
            // exits).
            //
            // t7 数组批补口：ns 为 :: 时重定向是**恒等映射**
            // （raw → ::raw 同一变量），链接无任何可观察语义——却会让
            // ns_transient 非空，全进程名路径快径守卫（with_var_slot/
            // read_var_scalar_top/set_var 标量臂）永久婉拒。stdlib.tcl
            // 顶层 `variable auto_execs_arr` 即此形（体帧缺席、永不恢
            // 复——实测 trans 常驻 1 条，eval 层循环 incr 全价回落
            // cmd_incr）。恒等重定向不落表。
            if !raw_name.contains("::") && ns_part.as_ref() != "::" {
                // 瞬态链接挂 ns_transient（体帧作用域——ns eval 体入口
                // take/退出恢复），不进 flat_aliases：upvar 的 eval 级
                // 别名是持久链接（var-3.10），variable 链接随声明体帧
                // 生灭、不漏入嵌套体（DIFF-8）。
                let existing = interp
                    .ns_transient
                    .iter_mut()
                    .find(|(k, _)| *k == raw_name);
                match existing {
                    Some((_, t)) => *t = qualified.to_string(),
                    None => interp
                        .ns_transient
                        .push((raw_name.to_string(), qualified.to_string())),
                }
                if !interp.ns_variable_links.iter().any(|x| x.as_str() == &*qualified) {
                    interp.ns_variable_links.push(qualified.to_string());
                }
            }
        } else {
            let local_name = split_var_tail(raw_name).to_string();
            let frame_idx = interp.frames.len() - 1;
            // The alias name leaves the slot model (links and slot cells
            // don't alias) — link-only aliasing keeps the frame's other
            // slots on their compiled fast path.
            let vlink = crate::interp::UpvarLink::Global(Rc::clone(&qualified));
            interp.degrade_frame_link(frame_idx, &local_name, &vlink);
            interp.frames[frame_idx].upvars.insert(
                Rc::from(local_name.as_str()),
                crate::interp::UpvarLink::Global(Rc::clone(&qualified)),
            );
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
                None => interp.global_get(&*qualified).cloned(),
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
                    super::super::vars::frame_log_link(
                        &mut interp.frames[frame_idx],
                        &local_name,
                    );
                }
            }
        }
    }
    Ok(Value::empty())
}

// ── subcommand implementations ─────────────────────────────────────────

/// `namespace eval name arg ?arg...?`
fn ns_eval(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 4 {
        return Err(Error::wrong_args_with_usage(
            "namespace eval", 4, args.len(),
            "name arg ?arg...?",
        ));
    }

    let ns_name = args[2].as_str();
    let qualified = qualify(&interp.current_namespace, ns_name);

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
        interp.current_namespace.to_string()
    };
    let parent_dead = parent_ns != "::" && !interp.namespaces.contains_key(&parent_ns);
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
            if interp.namespaces.contains_key(&node)
                && !interp
                    .ns_zombie_children
                    .iter()
                    .any(|(_, c)| c == &node)
            {
                interp
                    .ns_zombie_children
                    .push((parent_ns.clone(), node.clone()));
            }
        }
    }

    // Concatenate remaining args into the body
    let body = if args.len() == 4 {
        args[3].as_str().to_string()
    } else {
        args[3..]
            .iter()
            .map(|a| a.as_str())
            .collect::<Vec<&str>>()
            .join(" ")
    };

    // Push namespace context.  tclsh's namespace eval pushes a varFrame
    // visible to `info level 0` as the ns-eval command's source text
    // (25.9), and its exit appends
    // `(in namespace eval "<qualified>" script line N)` on error (25.6).
    interp
        .ns_level0
        .push(interp.cur_cmd_text.slice(&interp.cur_source).to_string());
    interp.ns_stack.push(qualified.clone());
    // CALL 条目载荷 = 本次 ns-eval 的**调用词**重建（tclsh 用
    // framePtr 的 objv；与 info level 0 的源文本可能不同）。
    interp
        .ns_call_text
        .push(Value::from_list(args).as_str().to_string());
    // Marks for the eval-level variable links this body creates — they
    // die with it (tclsh's ns-eval varFrame pops).
    let prev = std::mem::replace(&mut interp.current_namespace, Rc::from(qualified.clone()));
    // 顶层 slot 单元（C2'）：ns 体运行期间悬挂 ts——ns 体变量的解析规则
    // 是 ns 表（ts 分支会劫持，gen_basic 实证）。悬挂前 flush（pending
    // 落全局，ns 体变更叠加其上）；恢复后 invalidate（ns 体直写全局，
    // 恢复副本 stale——flush 会反向覆盖，只能失效拉新）。
    if interp.top_slots.is_some() {
        interp.top_flush();
    }
    let saved_ts = interp.top_slots.take();
    // 体帧瞬态作用域（深水探针 DIFF-8）：variable 的瞬态链接是帧作用
    // 域——体的声明不入外层、外层声明对体不可见。ns_transient 入口
    // take 清空、退出恢复。upvar 的 eval 级别名在 flat_aliases 持久
    // （var-3.10），不在此作用域内。
    let saved_transient = std::mem::take(&mut interp.ns_transient);
    let result = interp.eval(&body);
    interp.ns_transient = saved_transient;
    interp.top_slots = saved_ts;
    if interp.top_slots.is_some() {
        interp.top_invalidate();
    }
    interp.current_namespace = prev;
    interp.ns_stack.pop();
    interp.ns_level0.pop();
    interp.ns_call_text.pop();
    // Drop the variable links that belong to THIS namespace's variable
    // table: `variable`-declared bare-name links (transient — created for
    // this body) and any kept-alive variables of a self-deleted
    // namespace.  `upvar` links persist with the namespace itself
    // (tclsh: upvar inside `namespace eval` links the namespace's own
    // variable — var-3.10's `set foo::bar` still redirects afterwards).
    let flat_prefix = var_key(&format!("{}::", qualified));
    if !flat_prefix.is_empty() {
        interp.flat_aliases.retain(|(k, t)| {
            !(t.starts_with(&flat_prefix) && !k.contains("::"))
        });
        interp.ns_variable_links.retain(|t| !t.starts_with(&flat_prefix));
        interp.dead_flat.retain(|k| !k.starts_with(&flat_prefix));
        let mut i = 0;
        while i < interp.ns_eval_keep.len() {
            if interp.ns_eval_keep[i].starts_with(&flat_prefix) {
                let key = interp.ns_eval_keep.swap_remove(i);
                // D1 步骤 1：删经 global_remove（双删）。
                interp.global_remove(&key);
            } else {
                i += 1;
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
        let zombie_mine: Vec<String> = if interp.ns_zombie_children.is_empty() {
            Vec::new()
        } else {
            let (mine, rest): (Vec<_>, Vec<_>) =
                std::mem::take(&mut interp.ns_zombie_children)
                    .into_iter()
                    .partition(|(z, _)| z == &*qualified || z.starts_with(&cmd_prefix));
            interp.ns_zombie_children = rest;
            mine.into_iter().map(|(_, c)| c).collect()
        };
        if interp.namespaces.get(&*qualified).is_none() || !zombie_mine.is_empty() {
            // 垂死窗口的命令残留同规则（oracle n8 tst4：名单外新建命令
            // 只活到体帧退出；复活名单也在此收敛）。
            interp.ns_resurrect_cmds.remove(qualified.as_str());
            let dead_cmd_keys: Vec<String> = interp
                .procs
                .keys()
                .chain(interp.commands.keys())
                .chain(interp.ensembles.keys())
                .filter(|k| k.starts_with(&cmd_prefix))
                .cloned()
                .collect();
            if !dead_cmd_keys.is_empty() {
                for k in &dead_cmd_keys {
                    interp.procs.remove(k);
                    interp.commands.remove(k);
                    interp.ensembles.remove(k);
                    interp.command_categories.remove(k);
                    interp.command_meta.remove(k);
                    interp.import_aliases.remove(k);
                }
                interp.note_cmd_mutation();
            }
            // D1 步骤 1：purge 经 global_purge_prefix（arena 枚举 + 逐
            // 键双删，数组位/元素计数随键清理——与旧 globals.keys() 扫
            // 描 + array_globals/elem_counts 清理同构）。
            interp.global_purge_prefix(flat_prefix.as_str());
            if !zombie_mine.is_empty() {
                // 重建链登记摘除：僵尸名本身 + 体内在其名下新建的整棵
                // 子树（ns_order 残项无害——children 按 namespaces 表
                // 过滤，与 ns_delete inside 臂同口径）。
                interp.namespaces.retain(|k, _| {
                    k != &*qualified && !k.starts_with(&cmd_prefix)
                });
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
            let pending_rel = interp.err_pending_top.as_ref().and_then(|p| p.2);
            match pending_rel {
                Some(n) => interp.err_exit_frame_at(&tag, n),
                None => interp.err_exit_frame(&tag),
            }
        }
    }
    result
}

/// `namespace current` — no arguments allowed.
fn ns_current(interp: &Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 2 {
        return Err(Error::wrong_args_with_usage(
            "namespace current", 2, args.len(),
            "",
        ));
    }
    Ok(Value::from_str(&interp.current_namespace))
}

/// `namespace delete ?name ...?`
///
/// Each name must exist (message names the argument *as typed*); `::`
/// itself is silently ignored (tclsh: rc 0, no error).
fn ns_delete(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    for arg in &args[2..] {
        let typed = arg.as_str();
        let qualified = qualify(&interp.current_namespace, typed);
        if qualified == "::" {
            continue;
        }
        if !interp.namespaces.contains_key(&qualified) {
            return Err(Error::runtime(
                format!("unknown namespace \"{}\" in namespace delete command", typed),
                ErrorCode::NotFound,
            ));
        }
        // Already on the teardown path (a trace callback deleting it
        // again): tclsh's NS_TEARDOWN guard makes the second call a
        // silent no-op.
        if interp.ns_dying.contains(&qualified) {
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
        let prefix = format!("{}::", qualified);
        let inside = interp.current_namespace.as_ref() == qualified
            || interp.current_namespace.starts_with(&prefix);
        if inside {
            interp.namespaces.retain(|k, _| k != &qualified && !k.starts_with(&prefix));
        } else {
            interp.ns_dying.insert(qualified.clone());
        }
        // ...and any names its ancestors declared pointing into it
        if let Some(parent) = interp.namespaces.get_mut("::") {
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
                None => k.as_ref().to_string(),
            };
            if !bases.contains(&base) {
                bases.push(base);
            }
        }
        bases.sort();
        let mut kept: Vec<String> = Vec::new();
        for base in bases {
            // A `variable`-declared (at eval level) variable outlives the
            // namespace deletion for the rest of the declaring body
            // (var-1.16/1.17 read it after the self-delete).
            if interp.ns_variable_links.contains(&base) {
                interp.ns_eval_keep.push(base.clone());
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
            let elem_prefix = format!("{}(", base);
            let keys: Vec<Rc<str>> = interp.var_arena.root().keys_with_prefix(&elem_prefix);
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
        let sweep: Vec<Rc<str>> = interp.var_arena.root().keys_with_prefix(&var_prefix);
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
        // 体帧窗口内同名重建任一条即复活 ns——见 Interp.ns_resurrect_cmds；
        // oracle n8：不同名新建只在体帧内可解析、随体消亡）。
        if inside {
            let mut dead_cmd_keys: Vec<String> = interp
                .procs
                .keys()
                .chain(interp.commands.keys())
                .chain(interp.ensembles.keys())
                .filter(|k| *k == &qualified || k.starts_with(&prefix))
                .cloned()
                .collect();
            dead_cmd_keys.sort();
            dead_cmd_keys.dedup();
            if !dead_cmd_keys.is_empty() {
                interp
                    .ns_resurrect_cmds
                    .insert(qualified.clone(), dead_cmd_keys.into_iter().collect());
            }
        }
        let mut dead_procs: Vec<String> = interp
            .procs
            .keys()
            .filter(|k| *k == &qualified || k.starts_with(&prefix))
            .cloned()
            .collect();
        dead_procs.sort();
        let dead_defs: Vec<crate::interp::Rc<crate::interp::ProcDef>> = dead_procs
            .iter()
            .filter_map(|k| interp.procs.get(k).cloned())
            .collect();
        if inside {
            interp.procs.retain(|k, _| k != &qualified && !k.starts_with(&prefix));
        }
        let saved_ns = Some(std::mem::replace(&mut interp.current_namespace, Rc::clone(&interp.ns_root)));
        for key in &dead_procs {
            interp.fire_cmd_traces(key, key, "", "delete");
        }
        if let Some(ns) = saved_ns {
            interp.current_namespace = ns;
        }
        if !inside {
            interp.procs.retain(|k, _| k != &qualified && !k.starts_with(&prefix));
        }
        // After the delete traces fired, sweep their registrations for
        // commands that disappeared with the namespace (including
        // non-proc command keys that fire_cmd_traces never visits).
        interp
            .exec_traces
            .retain(|k, _| k != &qualified && !k.starts_with(&prefix));
        interp
            .cmd_traces
            .retain(|k, _| k != &qualified && !k.starts_with(&prefix));
        for def in &dead_defs {
            interp.purge_proc_artifacts(def);
        }

        // Remove namespace-scoped global variables (flat keys, no leading
        // ::), except the ones a live variable link keeps alive.
        // D1 步骤 1：retain 的 arena 等价（枚举 + 保留名单过滤 + 双删）。
        {
            let doomed: Vec<Rc<str>> = interp
                .var_arena
                .root()
                .keys_with_prefix(&var_prefix)
                .into_iter()
                .filter(|k| !kept.iter().any(|b| b == k.as_ref()))
                .collect();
            for k in doomed {
                interp.global_remove(&k);
            }
        }

        // Remove import aliases defined in, or pointing into, the tree.
        interp.import_aliases.retain(|alias, origin| {
            !alias.starts_with(&prefix) && !origin.starts_with(&prefix)
        });
        interp.ns_unknown.retain(|k, _| k != &qualified && !k.starts_with(&prefix));
        // Ensembles registered in (or under) the tree; an ensemble whose
        // BACKING namespace goes away goes too.
        interp.ensembles.retain(|k, def| {
            !k.starts_with(&prefix)
                && def.namespace != qualified
                && !def.namespace.starts_with(&prefix)
        });
        // The dying tree may have held a Tier1-named command — a coarse
        // sweep bump is cheaper than enumerating what just went away.
        super::super::vm_exec::note_tier1_sweep(interp);
        interp.note_cmd_mutation();
        // Deferred nuke (outside delete): the entity tables go away now
        // that every delete trace has returned — children/enums stop
        // listing it and resolution paths lose the tree (tclsh unlinks the
        // child-table entry last, but its nuke queue also drains before
        // the next command; the observable boundary is identical).
        if !inside {
            interp.namespaces.retain(|k, _| k != &qualified && !k.starts_with(&prefix));
            interp.ns_dying.remove(&qualified);
        }
    }
    Ok(Value::empty())
}

/// `namespace exists name`
fn ns_exists(interp: &Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 3 {
        return Err(Error::wrong_args_with_usage(
            "namespace exists", 3, args.len(),
            "name",
        ));
    }
    let qualified = qualify(&interp.current_namespace, args[2].as_str());
    // NS_DYING reads as gone (GetNamespaceFromObj checks the flag) even
    // while the entity is still on the teardown path.
    Ok(Value::from_bool(
        interp.namespaces.contains_key(&qualified)
            && !interp.ns_dying.contains(&qualified),
    ))
}

/// Validate that a named namespace exists, returning its qualified name.
///
/// tclsh distinguishes absolute names (bare `namespace "::x" not found`)
/// from relative ones (`namespace "x" not found in "::y"`).
fn require_ns(interp: &Interp, raw: &str) -> Result<String> {
    let qualified = qualify(&interp.current_namespace, raw);
    // A dying namespace rejects new argument-resolution the same way a
    // missing one does (GetNamespaceFromObj's NS_DYING check) — only
    // command/var *lookups through* the tree keep working during teardown.
    if interp.namespaces.contains_key(&qualified)
        && !interp.ns_dying.contains(&qualified)
    {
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
                raw, interp.current_namespace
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
            "namespace parent", 3, args.len(),
            "?name?",
        ));
    }
    let ns = if args.len() == 3 {
        require_ns(interp, args[2].as_str())?
    } else {
        interp.current_namespace.to_string()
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
            "namespace children", 4, args.len(),
            "?name? ?pattern?",
        ));
    }
    let ns = if args.len() >= 3 {
        require_ns(interp, args[2].as_str())?
    } else {
        interp.current_namespace.to_string()
    };
    let pattern = if args.len() >= 4 { Some(args[3].as_str()) } else { None };

    let prefix = if ns == "::" { "::".to_string() } else { format!("{}::", ns) };
    // tclsh walks the parent namespace's child TABLE (Tcl hash order,
    // keyed by the child's **tail** name — the same per-table tail hashing
    // as `info commands`); replay the creation log filtered to direct
    // children, hashing tails.
    let live = |key: &str| -> bool {
        key != ns.as_str()
            && key.strip_prefix(prefix.as_str())
                .map(|tail| !tail.contains("::"))
                .unwrap_or(false)
            && interp.namespaces.contains_key(key)
    };
    let mut seen: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for (i, k) in interp.ns_order.iter().enumerate() {
        if live(k) {
            seen.insert(k.as_str(), i);
        }
    }
    // The live children's names in their namespace, in the order the
    // namespaces came.
    let tails: Vec<&str> = interp
        .ns_order
        .iter()
        .enumerate()
        .filter(|(i, k)| seen.get(k.as_str()) == Some(i))
        .map(|(_, k)| k.strip_prefix(prefix.as_str()).unwrap_or(k))
        .collect();
    let children = crate::interp::tclhash::tcl_order(tails.iter().copied())
        .into_iter()
        .filter(|tail| {
            pattern
                .map(|p| crate::interp::glob_match(p, tail))
                .unwrap_or(true)
        })
        .map(|tail| format!("{}{}", prefix, tail))
        .collect::<Vec<_>>();
    Ok(Value::from_str(&children.join(" ")))
}

/// `namespace qualifiers string` — everything before the final colon run.
fn ns_qualifiers(args: &[Value]) -> Result<Value> {
    if args.len() != 3 {
        return Err(Error::wrong_args_with_usage(
            "namespace qualifiers", 3, args.len(),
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
            "namespace tail", 3, args.len(),
            "string",
        ));
    }
    Ok(Value::from_str(split_colon_pair(args[2].as_str()).1))
}

/// `namespace which ?-command|-variable? name`
fn ns_which(interp: &Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 3 || args.len() > 4 {
        return Err(Error::wrong_args_with_usage(
            "namespace which", 3, args.len(),
            "?-command? ?-variable? name",
        ));
    }

    let (kind, name) = if args.len() == 4 {
        let flag = args[2].as_str();
        match flag {
            "-command"  => ("command", args[3].as_str()),
            "-variable" => ("variable", args[3].as_str()),
            _ => return Err(Error::wrong_args_with_usage(
                "namespace which", 3, args.len(),
                "?-command? ?-variable? name",
            )),
        }
    } else {
        ("command", args[2].as_str())  // default is -command
    };

    let qualified = qualify(&interp.current_namespace, name);

    match kind {
        "command" => {
            if interp.procs.contains_key(&qualified)
                || interp.import_aliases.contains_key(&qualified)
                || interp.commands.contains_key(&qualified)
            {
                // tclsh 的对象命名空间只露 `my`；`self`/`next` 经
                // ::oo::Helpers（对象 ns 的 path）供给——裸名在对象 ns 内
                // which 到 ::oo::Helpers::self/next（oo4 p12/p13），而
                // 显式限定名 `::oo::ObjN::self` 在 tclsh 无此命令 → 空
                // （2026-11-15 实测）。rtcl 无 path 解析，per-object
                // self/next 以隐藏命令注册（列表面不可见）：which 时按
                // my_commands 归属重映射/吞掉。**仅限** my_commands 键——
                // 其余 hidden 命令（host bridge 等）照常 which 到
                // （http.tcl::_require_bridge 依赖，不回归）。
                if let Some(owner) = interp.oo.my_commands.get(&qualified) {
                    let tail = qualified.rsplit("::").next().unwrap_or("");
                    if matches!(tail, "self" | "next" | "nextto" | "classvariable") {
                        let owner_ns =
                            crate::interp::commands::oo::object_ns_owner(interp, owner);
                        if owner_ns.as_ref() == interp.current_namespace.as_ref() {
                            return Ok(Value::from_str(&format!("::oo::Helpers::{}", tail)));
                        }
                        return Ok(Value::empty());
                    }
                }
                Ok(Value::from_str(&qualified))
            } else if interp.procs.contains_key(name)
                || interp.import_aliases.contains_key(name)
                || interp.commands.contains_key(name)
            {
                Ok(Value::from_str(&qualify("::", name)))
            } else {
                // Builtins are keyed unqualified: `::set` → `::set`
                let stripped = qualified.strip_prefix("::").unwrap_or(&qualified);
                if !stripped.contains("::") && interp.commands.contains_key(stripped) {
                    Ok(Value::from_str(&qualified))
                } else {
                    Ok(Value::empty())
                }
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
                    interp.current_namespace.to_string()
                } else {
                    qualify(&interp.current_namespace, q)
                };
                let base = ns_path.strip_prefix("::").unwrap_or(&ns_path);
                if base.is_empty() {
                    t.to_string()
                } else {
                    format!("{}::{}", base, t)
                }
            } else if interp.current_namespace.as_ref() == "::" {
                name.to_string()
            } else {
                format!("{}::{}", &interp.current_namespace[2..], name)
            };
            let declared = interp
                .namespaces
                .get(interp.current_namespace.as_ref())
                .map(|info| info.variables.contains(&key))
                .unwrap_or(false);
            // D1 步骤 1：读经 arena。
            if interp.global_has(&key)
                || interp.var_nuke_pending.contains(&key)
                || declared
            {
                Ok(Value::from_str(&format!("::{}", key)))
            } else if interp.global_has(name) {
                Ok(Value::from_str(&format!("::{}", name)))
            } else {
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
            "namespace origin", 3, args.len(),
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
            "namespace code", 3, args.len(),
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
        Value::from_str(&interp.current_namespace.clone()),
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

    ensure_namespace(interp, ns.as_ref());
    let info = interp.namespaces.get_mut(ns.as_ref()).unwrap();
    if clear {
        info.export_patterns.clear();
    }
    if given.is_empty() {
        // No patterns: report the current list
        return Ok(Value::from_list(
            &info.export_patterns.iter().map(|s| Value::from_str(s)).collect::<Vec<_>>(),
        ));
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

    // `namespace import` with no patterns lists this namespace's
    // imported commands (namespace-old-9.5).
    if i >= args.len() {
        let prefix = ns_child_prefix(&cur);
        let mut names: Vec<String> = interp
            .import_aliases
            .keys()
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
        if p.is_empty() {
            return Err(Error::runtime(
                "empty import pattern".to_string(),
                ErrorCode::InvalidOp,
            ));
        }
        let qualified = qualify(&cur, p);
        let src = {
            let q = ns_qualifiers_str(&qualified);
            if q.is_empty() { "::".to_string() } else { q.to_string() }
        };
        // Tail comes from the pattern AS TYPED: `::e1::` has an empty tail
        // (imports nothing, silently) even though it resolves to `::e1`.
        let tail = ns_tail_str(p).to_string();

        if !interp.namespaces.contains_key(&src) {
            return Err(Error::runtime(
                format!("unknown namespace in import pattern \"{}\"", p),
                ErrorCode::NotFound,
            ));
        }
        if src == cur.as_ref() {
            // tclsh names the source namespace by its simple name
            let simple = ns_tail_str(&src).to_string();
            return Err(Error::runtime(
                format!(
                    "import pattern \"{}\" tries to import from namespace \"{}\" into itself",
                    p, simple
                ),
                ErrorCode::InvalidOp,
            ));
        }

        let exports = interp
            .namespaces
            .get(&src)
            .map(|info| info.export_patterns.clone())
            .unwrap_or_default();
        let prefix = ns_child_prefix(&src);
        // Candidates: the source's own procs plus its imported aliases —
        // an imported command re-exported by the source (`namespace
        // export *`) is imported as a NEW alias on the ultimate origin
        // (tclsh 8.6.17 namespace-22.1 chain).  Ensemble commands import
        // too (48.1: `namespace import foo::bar` where bar is an ensemble).
        let proc_keys: Vec<String> = interp.procs.keys().cloned().collect();
        let alias_keys: Vec<String> = interp.import_aliases.keys().cloned().collect();
        let ens_keys: Vec<String> = interp.ensembles.keys().cloned().collect();
        let matching: Vec<(String, String)> = proc_keys
            .iter()
            .chain(alias_keys.iter())
            .chain(ens_keys.iter())
            .filter(|k| {
                k.strip_prefix(&prefix)
                    .filter(|rest| !rest.contains("::") && crate::interp::glob_match(&tail, rest))
                    .filter(|rest| exports.iter().any(|e| crate::interp::glob_match(e, rest)))
                    .is_some()
            })
            .map(|k| (ns_tail_str(k).to_string(), k.clone()))
            .collect();

        // First pass: classify each candidate without mutating — tclsh
        // reports the first conflict before binding anything, so a failed
        // import leaves no partial aliases behind (namespace-old-9.15:
        // `can't import command "cmd1": already exists` imports no cmd2).
        let mut binds: Vec<(String, String)> = Vec::new();
        let mut removes: Vec<String> = Vec::new();
        let mut conflict: Option<String> = None;
        for (short_name, full_name) in &matching {
            let target = qualify(&cur, short_name);
            if let Some(existing) = interp.import_aliases.get(&target) {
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
            let at_global = cur.as_ref() == "::";
            let bare = target.trim_start_matches("::").to_string();
            let proc_hit = interp.procs.contains_key(&target)
                || (at_global && interp.procs.contains_key(&bare));
            let ens_hit = interp.ensembles.contains_key(&target)
                || (at_global && interp.ensembles.contains_key(&bare));
            // Importing over a builtin conflicts too (unknown is not a
            // command tclsh has pre-defined, so it never conflicts).
            let builtin_hit = at_global
                && bare != "unknown"
                && interp.commands.contains_key(&bare);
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
            super::super::vm_exec::note_tier1_mutation(interp, &key);
            if let Some(def) = interp.procs.remove(&key) {
                interp.purge_proc_artifacts(&def);
            }
            interp.ensembles.remove(&key);
            move_alias_origins(interp, &key, "");
        }
        for (target, full_name) in binds {
            super::super::vm_exec::note_tier1_mutation(interp, &target);
            if interp.import_aliases.insert(target.clone(), full_name).is_none() {
                interp.note_new_command(&target);
            }
        }
        interp.note_cmd_mutation();
    }

    Ok(Value::empty())
}

/// `namespace forget ?pattern ...?` — remove imports in the *current*
/// namespace whose origin matches each pattern.
fn ns_forget(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let cur = interp.current_namespace.clone();
    for pat in &args[2..] {
        let p = pat.as_str();
        let qualified = qualify(&cur, p);
        let src = {
            let q = ns_qualifiers_str(&qualified);
            if q.is_empty() { "::".to_string() } else { q.to_string() }
        };
        let tail = ns_tail_str(p).to_string();
        if !interp.namespaces.contains_key(&src) {
            return Err(Error::runtime(
                format!("unknown namespace in namespace forget pattern \"{}\"", p),
                ErrorCode::NotFound,
            ));
        }
        let src_prefix = ns_child_prefix(&src);
        interp.import_aliases.retain(|alias, origin| {
            // The alias lives in the current namespace iff its qualifiers
            // ARE the current namespace (global aliases have none).
            let alias_ns = ns_qualifiers_str(alias);
            let in_cur = if cur.as_ref() == "::" {
                alias_ns.is_empty()
            } else {
                alias_ns == cur.as_ref()
            };
            let from_src = origin
                .strip_prefix(&src_prefix)
                .filter(|rest| !rest.contains("::") && crate::interp::glob_match(&tail, rest))
                .is_some();
            !(in_cur && from_src)
        });
        super::super::vm_exec::note_tier1_sweep(interp);
        interp.note_cmd_mutation();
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
            "namespace inscope", 4, args.len(),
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

/// `namespace path ?pathList?` — stub.
fn ns_path(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() > 3 {
        return Err(Error::wrong_args_with_usage(
            "namespace path", 2, args.len(),
            "?pathList?",
        ));
    }
    // TODO: command resolution path
    Ok(Value::empty())
}

/// `namespace unknown ?script?` — per-namespace unknown-command handler.
/// Reading returns the namespace's own handler ("" when unset); the global
/// namespace reports the default `::unknown`.
fn ns_unknown(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() > 3 {
        return Err(Error::wrong_args_with_usage(
            "namespace unknown", 3, args.len(),
            "?script?",
        ));
    }
    let cur = interp.current_namespace.clone();
    if args.len() == 3 {
        let script = args[2].as_str().to_string();
        interp.ns_unknown.insert(cur.to_string(), script);
        return Ok(args[2].clone());
    }
    if let Some(h) = interp.ns_unknown.get(cur.as_ref()) {
        return Ok(Value::from_str(h));
    }
    if cur.as_ref() == "::" {
        return Ok(Value::from_str("::unknown"));
    }
    Ok(Value::empty())
}

/// `namespace upvar ns ?otherVar myVar ...?`
fn ns_upvar(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 3 || !(args.len() - 3).is_multiple_of(2) {
        return Err(Error::wrong_args_with_usage(
            "namespace upvar", 3, args.len(),
            "ns ?otherVar myVar ...?",
        ));
    }
    let nsq = require_ns(interp, args[2].as_str())?;
    let mut i = 3;
    while i + 1 < args.len() {
        let other = args[i].as_str();
        let my = args[i + 1].as_str();
        let target = var_key(&qualify(&nsq, other));
        if let Some(frame_idx) = interp.var_frame_idx() {
            interp.frames[frame_idx]
                .upvars
                .insert(Rc::from(my), crate::interp::UpvarLink::Global(Rc::from(target)));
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
            "namespace ensemble", 3, args.len(),
            "subcommand ?arg ...?",
        ));
    }
    match resolve_ensemble_subcmd(args[2].as_str())? {
        "configure" => ens_configure(interp, &args[3..]),
        "create" => ens_create(interp, &args[3..]),
        "exists" => {
            let mut out = Vec::new();
            for a in &args[3..] {
                out.push(Value::from_bool(
                    find_ensemble_key(interp, a.as_str()).is_some(),
                ));
            }
            Ok(Value::from_list(&out))
        }
        _ => unreachable!("resolve_ensemble_subcmd validated"),
    }
}

/// Options accepted by `namespace ensemble create` (tclsh order in the
/// bad-option message).
const ENS_CREATE_OPTIONS: [&str; 6] = [
    "-command", "-map", "-parameters", "-prefixes", "-subcommands", "-unknown",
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
            format!(
                "expected boolean value but got \"{}\" for \"{}\"",
                s, opt
            ),
            ErrorCode::Generic,
        )),
    }
}

/// Parse a `-map` value: pairs of subcommand → implementation prefix.
/// The implementation prefix's FIRST word is qualified against the
/// backing namespace at set time (tclsh: `-map {b b}` reads back as
/// `{b ::b}`); remaining words stay as typed.
fn parse_ens_map(
    interp: &Interp,
    ns: &str,
    v: &Value,
) -> Result<Vec<(String, Vec<String>)>> {
    let _ = ns;
    let items = v
        .as_list()
        .ok_or_else(|| Error::runtime("missing value to go with key".to_string(), ErrorCode::InvalidOp))?;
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
                "ensemble subcommand implementations must be non-empty lists"
                    .to_string(),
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
            qualify(&interp.current_namespace, &words[0])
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
            "namespace ensemble create", 2, opts.len() + 2,
            "?option value ...?",
        ));
    }
    let ns = interp.current_namespace.clone();
    // The ensemble command is named after the namespace and lives in its
    // PARENT (tclsh: `namespace eval ns {namespace ensemble create}` yields
    // the command `ns`, callable from the parent level).
    let mut name = if ns.as_ref() == "::" {
        ns.to_string()
    } else {
        let tail = ns.rsplit("::").next().unwrap_or("").to_string();
        match parent_of(&ns) {
            p if p == "::" => tail,
            p => format!("{}::{}", p, tail),
        }
    };
    let mut def = crate::interp::EnsembleDef {
        namespace: ns.to_string(),
        map: Vec::new(),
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
            "-command" => name = qualify(&ns, val.as_str()),
            "-map" => def.map = parse_ens_map(interp, &ns, val)?,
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
    // note_tier1_mutation 自带叶名过滤——非 Tier1 名的 ensemble 零成本。
    super::super::vm_exec::note_tier1_mutation(interp, &name);
    if interp.ensembles.insert(name.clone(), def).is_none() {
        interp.note_new_command(&name);
    }
    interp.note_cmd_mutation();
    Ok(Value::empty())
}

/// [`find_ensemble_key`] plus a clone of the ensemble's definition, for
/// dispatch.
pub(crate) fn find_ensemble(
    interp: &Interp,
    name: &str,
) -> Option<(String, crate::interp::EnsembleDef)> {
    let key = find_ensemble_key(interp, name)?;
    let def = interp.ensembles.get(&key)?.clone();
    Some((key, def))
}

/// Resolve an ensemble command name the way dispatch does (exact,
/// namespace-qualified, `::`-prefixed, colon-run normalise, then through
/// import-alias origin chains).
///
/// Keys are probed one at a time (not collected into a Vec first): this
/// runs on EVERY dispatch that misses the proc table, so the common case
/// (a builtin — no ensemble anywhere) must not allocate five candidate
/// `String`s per command.
pub(crate) fn find_ensemble_key(interp: &Interp, name: &str) -> Option<String> {
    let cur = &interp.current_namespace;
    if interp.ensembles.contains_key(name) {
        return Some(name.to_string());
    }
    if cur.as_ref() != "::" && !name.starts_with("::") {
        let qualified = qualify(cur, name);
        if interp.ensembles.contains_key(&qualified) {
            return Some(qualified);
        }
    }
    if !name.starts_with("::") {
        // A relative name from the global level names `::name`.
        let global = format!("::{}", name);
        if interp.ensembles.contains_key(&global) {
            return Some(global);
        }
    }
    if name.contains("::") {
        let norm = normalise(name);
        if norm != name && interp.ensembles.contains_key(&norm) {
            return Some(norm);
        }
        // An absolute simple name (`::ns`, or a colon run like `::::n1`
        // that normalises to one) reaches an ensemble registered under the
        // bare tail in the parent namespace (ensemble create's default).
        // Probed even when normalise is the identity (`::ens` → `ens`).
        if let Some(bare) = norm.strip_prefix("::") {
            if !bare.contains("::") && interp.ensembles.contains_key(bare) {
                return Some(bare.to_string());
            }
        }
    }
    // Import alias pointing at an ensemble (nothing to chase without aliases)
    if !interp.import_aliases.is_empty() {
        if let Some(found) = lookup_command_key(interp, name) {
            if let Some(origin) = origin_of(interp, &found) {
                if interp.ensembles.contains_key(&origin) {
                    return Some(origin);
                }
            }
        }
    }
    None
}

/// The ensemble's candidate subcommands: `-subcommands` when configured,
/// otherwise the backing namespace's exported commands (procs and import
/// aliases one level under the namespace matching its export patterns).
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
        .namespaces
        .get(&def.namespace)
        .map(|info| info.export_patterns.clone())
        .unwrap_or_default();
    let prefix = ns_child_prefix(&def.namespace);
    let mut names: Vec<String> = interp
        .procs
        .keys()
        .map(|s| s.as_str())
        .chain(interp.import_aliases.keys().map(|s| s.as_str()))
        .filter_map(|k| {
            k.strip_prefix(&prefix)
                .filter(|rest| !rest.contains("::"))
                .filter(|rest| {
                    exports
                        .iter()
                        .any(|e| crate::interp::glob_match(e, rest))
                })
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
        return Ok(Some(vec![qualify(&def.namespace, sub)]));
    }
    if def.prefixes {
        // Prefix pool: map keys first, then the candidates.
        let mut pool: Vec<String> =
            def.map.iter().map(|(k, _)| k.clone()).collect();
        for c in &candidates {
            if !pool.contains(c) {
                pool.push(c.clone());
            }
        }
        let matches: Vec<&String> =
            pool.iter().filter(|s| s.starts_with(sub)).collect();
        if matches.len() == 1 {
            let m = matches[0];
            if let Some((_, words)) = def.map.iter().find(|(k, _)| k == m) {
                return Ok(Some(words.clone()));
            }
            return Ok(Some(vec![qualify(&def.namespace, m)]));
        }
        if matches.len() > 1 {
            let listed: Vec<&str> =
                matches.iter().map(|s| s.as_str()).collect();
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
fn ens_miss_error(
    interp: &Interp,
    def: &crate::interp::EnsembleDef,
    sub: &str,
) -> Error {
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

/// Run `call` (a resolved command word list).  tclsh's EnsembleInvoke
/// evaluates the implementation with TCL_EVAL_INVOKE — the *caller's*
/// namespace context, no switch to the backing namespace (46.7: the impl
/// `::namespace delete ns` must resolve `ns` where the caller resolves it).
fn ens_run(
    interp: &mut Interp,
    ns: &str,
    call: &[Value],
) -> Result<Value> {
    let _ = ns;
    interp.dispatch_values(call)
}

/// Seed the errorInfo for the bad-completion errors raised at the
/// `-unknown` handler site (47.4): a fresh info — message plus the
/// `result of ensemble unknown subcommand handler: <call>` tag — that the
/// enclosing harness then appends `invoked from within` to.
fn ens_tag_handler_error(interp: &mut Interp, msg: &str, call_text: &str) {
    interp.err_info = Some(format!(
        "{}\n    result of ensemble unknown subcommand handler: {}",
        msg, call_text
    ));
}

/// Ensemble command dispatch: `ens sub ?args...?`.
pub(crate) fn dispatch_ensemble(
    interp: &mut Interp,
    ens_key: &str,
    def: crate::interp::EnsembleDef,
    args: &[Value],
) -> Result<Value> {
    let words = &args[1..];
    // `-parameters`: that many leading words are ALWAYS parameter values
    // (kept so at least one word remains for the subcommand).
    let nparams = def
        .parameters
        .len()
        .min(words.len().saturating_sub(1));
    let (params, rest) = words.split_at(nparams);
    if rest.is_empty() {
        return Err(Error::wrong_args_with_usage(
            ens_key, 2, args.len(), "subcommand ?arg ...?",
        ));
    }
    let sub = rest[0].as_str();

    match ens_resolve(interp, &def, sub) {
        Err(e) => return Err(e),
        Ok(Some(impl_words)) => {
            let mut call: Vec<Value> = impl_words
                .iter()
                .map(|w| Value::from_str(w.as_str()))
                .collect();
            call.extend(params.iter().cloned());
            call.extend(rest[1..].iter().cloned());
            return ens_run(interp, &def.namespace, &call);
        }
        Ok(None) => {}
    }

    // No match: run the `-unknown` handler when configured.  The handler
    // gets (ensemble, subcommand, args...); its return value is a command
    // prefix used when the retry still doesn't find the subcommand.
    if let Some(handler) = def.unknown.clone() {
        let mut call: Vec<Value> =
            handler.iter().map(|w| Value::from_str(w.as_str())).collect();
        // The handler sees the ensemble's fully-qualified name (47.2:
        // `ns spong` at global passes `::ns` to `::ns::Magic`).
        let ens_display = if ens_key.starts_with("::") {
            ens_key.to_string()
        } else {
            qualify(&interp.current_namespace, ens_key)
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
        let handler_result = match interp.dispatch_values(&call) {
            Err(e) if e.is_break() => {
                ens_tag_handler_error(
                    interp,
                    "unknown subcommand handler returned bad code: break",
                    &call_text,
                );
                return Err(Error::runtime(
                    "unknown subcommand handler returned bad code: break"
                        .to_string(),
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
                    "unknown subcommand handler returned bad code: continue"
                        .to_string(),
                    ErrorCode::InvalidOp,
                ));
            }
            Err(e) => {
                if interp.err_is_error(&e) {
                    if let Some(info) = &mut interp.err_info {
                        info.push_str(&format!(
                            "\n    invoked from within\n\"{}\"\n    (ensemble unknown subcommand handler)",
                            call_text
                        ));
                    }
                }
                return Err(e);
            }
            Ok(v) => v,
        };
        // Retry the subcommand lookup once (the handler may have defined
        // implementations); refresh the definition first.
        let def2 = interp.ensembles.get(ens_key).cloned();
        if let Some(def2) = def2 {
            match ens_resolve(interp, &def2, sub) {
                Err(e) => return Err(e),
                Ok(Some(impl_words)) => {
                    let mut call: Vec<Value> = impl_words
                        .iter()
                        .map(|w| Value::from_str(w.as_str()))
                        .collect();
                    call.extend(params.iter().cloned());
                    call.extend(rest[1..].iter().cloned());
                    return ens_run(interp, &def2.namespace, &call);
                }
                Ok(None) => {}
            }
        }
        // Retry failed: dispatch the handler's returned prefix, or report
        // the (refreshed) miss.
        match handler_result.as_list_strict() {
            Ok(prefix) if !prefix.is_empty() => {
                let mut call: Vec<Value> = prefix.clone();
                call.extend(params.iter().cloned());
                call.extend(rest[1..].iter().cloned());
                // The returned prefix can lead straight back to this
                // ensemble with another missing subcommand: each hop is
                // one nesting level.
                interp.enter_nested()?;
                let r = ens_run(interp, &def.namespace, &call);
                interp.leave_nested();
                return r;
            }
            Ok(_) => {
                return Err(ens_miss_error(interp, &def, sub));
            }
            Err(e) => {
                // The handler's result must parse as a list; unparseable
                // results error here (47.6: `return "\{"` → unmatched
                // open brace).
                interp.err_info = Some(format!(
                    "{}\n    while parsing result of ensemble unknown subcommand handler",
                    e.message
                ));
                return Err(Error::Msg(e.message.to_string()));
            }
        }
    }

    Err(ens_miss_error(interp, &def, sub))
}

/// `namespace ensemble configure ensemble ?-option value ...?`
fn ens_configure(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.is_empty() {
        return Err(Error::wrong_args_with_usage(
            "namespace ensemble configure", 3, args.len() + 3,
            "cmdname ?-option value ...? ?arg ...?",
        ));
    }
    let typed = args[0].as_str().to_string();
    // The ensemble command name — or the name of its backing namespace
    // (45.1: `namespace ensemble configure ::ns` inside `ns` names the
    // namespace whose attached ensemble is meant).
    let key = find_ensemble_key(interp, &typed)
        .or_else(|| {
            let ns = if typed.starts_with("::") {
                normalise(&typed)
            } else if interp.current_namespace.as_ref() == "::" {
                format!("::{}", typed)
            } else {
                qualify(&interp.current_namespace, &typed)
            };
            interp
                .ensembles
                .iter()
                .find(|(_, def)| def.namespace == ns)
                .map(|(k, _)| k.clone())
        })
        .ok_or_else(|| {
        if command_exists(interp, &typed) {
            Error::runtime(
                format!("\"{}\" is not an ensemble command", typed),
                ErrorCode::InvalidOp,
            )
        } else {
            Error::runtime(
                format!("unknown command \"{}\"", typed),
                ErrorCode::NotFound,
            )
        }
    })?;
    // Commands that exist as procs/builtins/aliases but not ensembles.
    if args.len() == 1 {
        // Full option list, tclsh's fixed order.
        let def = interp.ensembles.get(&key).unwrap();
        let map_items: Vec<Value> = def
            .map
            .iter()
            .flat_map(|(k, words)| {
                let mut v = vec![Value::from_str(k)];
                v.push(Value::from_list(
                    &words.iter().map(|w| Value::from_str(w.as_str())).collect::<Vec<_>>(),
                ));
                v
            })
            .collect();
        let unknown = Value::from_list(
            &def.unknown
                .as_ref()
                .map(|u| u.iter().map(|w| Value::from_str(w.as_str())).collect::<Vec<_>>())
                .unwrap_or_default(),
        );
        let subcmds = Value::from_list(
            &def.subcommands
                .as_ref()
                .map(|u| u.iter().map(|w| Value::from_str(w.as_str())).collect::<Vec<_>>())
                .unwrap_or_default(),
        );
        return Ok(Value::from_list(&[
            Value::from_str("-map"),
            Value::from_list(&map_items),
            Value::from_str("-namespace"),
            Value::from_str(&def.namespace),
            Value::from_str("-parameters"),
            Value::from_list(&def.parameters.iter().map(|w| Value::from_str(w.as_str())).collect::<Vec<_>>()),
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
                let m: Vec<&'static str> =
                    pool.iter().copied().filter(|o| o.starts_with(raw)).collect();
                if m.len() == 1 { Some(m[0]) } else { None }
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
            let def = interp.ensembles.get(&key).unwrap();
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
                    &def.parameters.iter().map(|w| Value::from_str(w.as_str())).collect::<Vec<_>>(),
                )),
                "-prefixes" => Ok(Value::from_bool(def.prefixes)),
                "-subcommands" => Ok(Value::from_list(
                    &def.subcommands
                        .as_ref()
                        .map(|u| {
                            u.iter().map(|w| Value::from_str(w.as_str())).collect::<Vec<_>>()
                        })
                        .unwrap_or_default(),
                )),
                "-unknown" => Ok(Value::from_list(
                    &def.unknown
                        .as_ref()
                        .map(|u| {
                            u.iter().map(|w| Value::from_str(w.as_str())).collect::<Vec<_>>()
                        })
                        .unwrap_or_default(),
                )),
                other => {
                    let mut list: Vec<&str> = ENS_CREATE_OPTIONS.to_vec();
                    list.push("-namespace");
                    Err(Error::runtime(
                        format!(
                            "bad option \"{}\": must be {}",
                            other,
                            join_or(&list)
                        ),
                        ErrorCode::InvalidOp,
                    ))
                }
            };
        }
        let val = &args[i + 1];
        match opt {
            "-map" => {
                let ns = interp.ensembles.get(&key).unwrap().namespace.clone();
                let parsed = parse_ens_map(interp, &ns, val)?;
                interp.ensembles.get_mut(&key).unwrap().map = parsed;
            }
            _ => {
                let def = interp.ensembles.get_mut(&key).unwrap();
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
                            format!(
                                "bad option \"{}\": must be {}",
                                other,
                                join_or(&list)
                            ),
                            ErrorCode::InvalidOp,
                        ));
                    }
                }
            }
        }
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
fn parent_ns(ns: &str) -> String {
    let q = ns_qualifiers_str(ns);
    if q.is_empty() {
        "::".to_string()
    } else {
        q.to_string()
    }
}

/// Resolve a command name (relative or `::`-qualified) to its registered
/// key: procs are stored fully qualified, builtins unqualified.  Returns
/// the *alias* key when the name is an import alias.
pub(crate) fn lookup_command_key(interp: &Interp, name: &str) -> Option<String> {
    let qualified = qualify(&interp.current_namespace, name);
    if interp.procs.contains_key(&qualified) || interp.import_aliases.contains_key(&qualified) {
        return Some(qualified);
    }
    if interp.commands.contains_key(&qualified) {
        return Some(qualified);
    }
    if interp.procs.contains_key(name)
        || interp.import_aliases.contains_key(name)
        || interp.commands.contains_key(name)
    {
        return Some(qualify("::", name));
    }
    // Builtins are keyed unqualified: `::set` resolves to `set`
    let stripped = qualified.strip_prefix("::")?;
    if !stripped.contains("::") && interp.commands.contains_key(stripped) {
        return Some(qualified);
    }
    None
}

/// Follow the import-alias chain from a command name to the fully
/// qualified name of the original command.
pub(crate) fn origin_of(interp: &Interp, name: &str) -> Option<String> {
    let mut key = lookup_command_key(interp, name)?;
    while let Some(next) = interp.import_aliases.get(&key) {
        key = next.clone();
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
        assert_eq!(
            eval("namespace eval :::m1::: {namespace current}"),
            "::m1"
        );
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
    fn test_delete_unknown_message_and_silent_global() {
        assert_eq!(
            eval_err("namespace delete ::nope"),
            "unknown namespace \"::nope\" in namespace delete command"
        );
        assert_eq!(eval_err("namespace delete nosuch"), "unknown namespace \"nosuch\" in namespace delete command");
        assert_eq!(eval("set x 5; namespace delete ::; set x"), "5");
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
