//! TclOO definition machinery: `oo::define`, `oo::objdefine`, `DefWordSpec`
//! table, slot dispatch, `def_dispatch`, and `property` definitions.

use super::*;
use crate::interp::error_code as ec;

// ── oo::define / oo::objdefine ─────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
pub(super) fn run_define_script(
    interp: &mut Interp,
    target: DefineTarget,
    script_val: &Value,
    tag_kind: &str,
    // 体词坐标（TIP #280 provenance：oo::define 命令词序内的脚本词位
    // 与总数——定义脚本内命令的绝对行锚，oo-22.7/8 机制映射）。
    script_word_idx: usize,
    script_total_args: usize,
    // 2b（tclOOBasic.c:287-308 TclOO_Class_Constructor）：类内建构造器经
    // 合成调用 `{::oo::define <obj> <script>}` 驱动定义脚本——该合成列表
    // 作为本层 ns_level0 / ns_call_text（`info level 0` 与 `-errorstack`
    // 的 `CALL {::oo::define ::C {...}}` 单源）。
    call_override: Option<String>,
) -> Result<Value> {
    let name = match &target {
        DefineTarget::Class(c) | DefineTarget::Object(c) => c.clone(),
    };
    // TIP 524 语境 ns 单源（tclOOCall.c TclOOGetDefineContextNamespace，
    // oo-43 机制映射）：定义脚本在定义链解析出的命名空间求值——
    // 类目标 = ::oo::define 语境（forClass），对象目标 = ::oo::objdefine
    // 语境。
    let for_class = matches!(target, DefineTarget::Class(_));
    let ns_name = resolve_defns_ns(interp, &name, for_class).ok_or_else(|| {
        crate::interp::commands::list::set_error_code(interp, ec::TCL_OO_MONKEY_BUSINESS);
        Error::Msg("no definition namespace available".to_string())
    })?;
    // tclOODefineCmds.c GenerateErrorInfo（oo-18.6/18.7/18.9）：出口帧名
    // = 求值后实体的**当前**名（脚本内 rename 即时生效），实体已删则
    // 用入场名；>30 字节截断加 "..."（OBJNAME_LENGTH_IN_ERRORINFO_LIMIT）。
    let ns_id = interp.oo.obj_get(&name).map(|o| o.ns);
    interp.oo.define_stack.push(target);
    interp.oo.define_deleted.push(Default::default());
    // D4：定义脚本体帧深记录（info frame proc 键抑制判据——定义脚本
    // 不推帧，命令帧属于本帧；与 define_stack 同生灭）。
    let define_body_depth = interp.frames.len();
    interp.oo.define_frame_depths.push(define_body_depth);
    let prev = interp.current_namespace;
    let mut new_ns = interp.syms.borrow_mut().intern(&ns_name);
    core::mem::swap(&mut interp.current_namespace, &mut new_ns);
    // 定义脚本 = 一个 Tcl 作用域（tclsh：`uplevel 1`/`info level` 从体内
    // proc 回到定义语境，level 0 = 外层定义命令文本；oo-28.1/36.9）。
    let ns_fid = interp.alloc_frame_id();
    interp.ns.ns_stack.push(ns_name.clone());
    interp.ns.ns_frame_ids.push(ns_fid);
    interp.record_ns_frame_epoch(&ns_name, ns_fid);
    let level0_text =
        call_override.unwrap_or_else(|| interp.cur_cmd_text.slice(&interp.cur_source).to_string());
    interp.ns.ns_level0.push(level0_text.clone());
    interp.ns.ns_call_text.push(level0_text);
    let saved_phys = std::mem::replace(&mut interp.phys_call_frame, (ns_fid, None, None));
    if interp.top_slots.is_some() {
        interp.top_flush();
    }
    let saved_ts = interp.top_slots.take();
    // X15/info-frame：脚本 Value 携带字面量 provenance——经
    // eval_arg_with_cmd_frame 锚定（namespace eval 同律）；此前 &str
    // 裸 eval 丢锚，定义脚本内命令行坍缩为括号相对（oo-22.7 钉形：
    // `method line1 {} {info frame 0}` 的行 = 文件行）。
    let r = interp.eval_site_arg(
        super::super::super::eval_site::EvalSite::ScriptArgument,
        script_word_idx,
        script_val,
        script_total_args,
    );
    interp.phys_call_frame = saved_phys;
    interp.top_slots = saved_ts;
    if interp.top_slots.is_some() {
        interp.top_invalidate();
    }
    interp.ns.ns_stack.pop();
    interp.ns.ns_frame_ids.pop();
    interp.ns.ns_level0.pop();
    interp.ns.ns_call_text.pop();
    interp.current_namespace = prev;
    interp.finish_deferred_ns_deletes();
    interp.oo.define_frame_depths.pop();
    interp.oo.define_stack.pop();
    interp.oo.define_deleted.pop();
    if let Err(e) = &r {
        if interp.err_is_error(e) {
            // 出口标记词：oo::define 脚本 = "class"、oo::objdefine 脚本
            // = "object"、类语境的 `self <script>`（对类跑 objdefine 语
            // 境）= "class object"（oracle s1/s2 实测）。
            let cur_name = match ns_id {
                Some(nid) => current_key_of_ns(interp, nid).unwrap_or_else(|| name.clone()),
                None => name.clone(),
            };
            let limit = 30usize;
            let shown = if cur_name.len() > limit {
                format!("{}...", &cur_name[..limit])
            } else {
                cur_name.clone()
            };
            let tag = format!("in definition script for {tag_kind} \"{shown}\"");
            interp.err_exit_frame(&tag);
        }
    }
    r
}

/// TIP 524 定义语境 ns 解析（tclOOCall.c TclOOGetDefineContextNamespace
/// + AddSimpleDefineNamespaces 机制映射）：定义链 = 对象 mixins 的类链
/// （mixin 一致段）→ selfCls 类链（本类 → superclasses 递归，类级
/// mixins 先行）；逐类取 clsDefinitionNs（for_class）/objDefinitionNs
/// （非 for_class），**首个可解析**（ns 在席）的名胜出；全空/不可解析
/// → None（oracle："no definition namespace available"）。核心锁定值
/// （::oo::class 的 ::oo::define / ::oo::object 的 ::oo::objdefine）
/// 由链尾自然覆盖。
pub(super) fn resolve_defns_ns(
    interp: &Interp,
    target_key: &str,
    for_class: bool,
) -> Option<String> {
    let mut chain: Vec<String> = Vec::new();
    // 同一 definer 类再现 = 链位后移（AddDefinitionNamespaceToChain 的
    // memmove「as late as possible」律）——重复键移到当前尾。
    let mut push_late = |chain: &mut Vec<String>, k: String| {
        if let Some(pos) = chain.iter().position(|x| x == &k) {
            let e = chain.remove(pos);
            chain.push(e);
        } else {
            chain.push(k);
        }
    };
    fn collect(
        interp: &Interp,
        cls_key: &str,
        chain: &mut Vec<String>,
        push_late: &mut impl FnMut(&mut Vec<String>, String),
    ) {
        let Some(c) = interp.oo.class_of(cls_key) else {
            return;
        };
        for m in &c.mixins {
            collect(interp, m, chain, push_late);
        }
        push_late(chain, cls_key.to_string());
        for s in &c.superclasses {
            collect(interp, s, chain, push_late);
        }
    }
    // 对象 mixins 的类链（两遍扫描的净序：mixin 段在前）。
    let obj_mixins: Vec<String> = interp
        .oo
        .obj_get(target_key)
        .map(|o| o.mixins().to_vec())
        .unwrap_or_default();
    for m in &obj_mixins {
        collect(interp, m, &mut chain, &mut push_late);
    }
    // selfCls：类目标 = 元类链；对象目标 = 所属类链。
    if let Some(o) = interp.oo.obj_get(target_key) {
        let cls = interp.oo.name_of(o.class).to_string();
        collect(interp, &cls, &mut chain, &mut push_late);
    }
    for cls in &chain {
        let defns = interp.oo.class_of(cls).and_then(|c| {
            if for_class {
                c.defns_class.clone()
            } else {
                c.defns_instance.clone()
            }
        });
        if let Some(ns) = defns {
            if interp.ns_exists(&ns) {
                return Some(ns);
            }
        }
    }
    None
}

/// 对象命名空间的当前属主键（oo_rename 保持 ns id、平移 ns_to_owner；
/// key==ns 形无条目）：oo-18.6/18.7 出口帧改名跟随的解析单源。
fn current_key_of_ns(interp: &Interp, ns_id: u32) -> Option<String> {
    if let Some(&owner) = interp.oo.ns_to_owner.get(&ns_id) {
        return Some(interp.oo.name_of(owner).to_string());
    }
    if interp.oo.objects.contains_key(&ns_id) {
        return Some(interp.oo.name_of(ns_id).to_string());
    }
    None
}

pub(super) extern "Rust" fn cmd_oo_define(interp: &mut Interp, args: &[Value]) -> Result<Value> {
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
        Some(k) if interp.oo.is_class(k) => k.to_string(),
        Some(_) => return Err(does_not_refer!(interp, false, &typed)),
        None => return Err(does_not_refer!(interp, true, &typed)),
    };
    if args.len() == 3 {
        let script = args[2].as_str().to_string();
        // definitionnamespace 的 ns 参数按调用方 ns 解析（p18 实测：
        // `namespace eval ns1 {oo::define C definitionnamespace inner}`
        // → ::ns1::inner）——进语境前捕获。
        let caller_id = interp
            .oo
            .intern_name(interp.syms.borrow().get(interp.current_namespace));
        let prev_caller = core::mem::replace(&mut interp.oo.define_caller_ns, Some(caller_id));
        drop(script);
        let r = run_define_script(
            interp,
            DefineTarget::Class(canonical),
            &args[2],
            "class",
            2,
            args.len(),
            None,
        );
        interp.oo.define_caller_ns = prev_caller;
        r
    } else {
        // Multi-word form: the words form a single command evaluated in the
        // definition context, with no definition-script error frame
        // (tclsh: `oo::define C error foo` reports only the outer frame).
        interp
            .oo
            .define_stack
            .push(DefineTarget::Class(canonical.to_string()));
        let prev_prefix = interp
            .oo
            .define_cmd_prefix
            .replace(format!("oo::define {}", typed));
        let prev = interp.current_namespace;
        let ns_name = resolve_defns_ns(interp, &canonical, true).ok_or_else(|| {
            crate::interp::commands::list::set_error_code(interp, ec::TCL_OO_MONKEY_BUSINESS);
            Error::Msg("no definition namespace available".to_string())
        })?;
        let mut new_ns = interp.syms.borrow_mut().intern(&ns_name);
        core::mem::swap(&mut interp.current_namespace, &mut new_ns);
        let caller_id = interp.oo.intern_name(interp.syms.borrow().get(prev));
        let prev_caller = core::mem::replace(&mut interp.oo.define_caller_ns, Some(caller_id));
        // 多词形词锚（oo-22.7/8；tclOODefineCmds.c MagicDefinitionInvoke
        // 的 TclInitRewriteEnsemble 词位携带律）：def 词重分派沿用**外层
        // 命令**的字面量词序（剥去 [defcmd, target] 两头词），def 词体的
        // TIP280 词锚（body_provenance 臂 1）在外层文件行上解析。词序
        // 1:1 对齐（无动态词/{*}）才携带——否则保原样（oracle 的
        // TclArgumentGet 同样只跟踪字面量词）。
        let saved_srcs = if interp.cur_cmd_word_srcs.len() == args.len() && args.len() > 2 {
            let sliced = interp.cur_cmd_word_srcs.offset_skip(2);
            Some(std::mem::replace(&mut interp.cur_cmd_word_srcs, sliced))
        } else {
            None
        };
        // 定义词上下文以**帧深**为界：多词形的词在调用方帧执行，
        // 嵌套 proc 里的 `self` 等定义词不再有效（oo-36.9：直接调用
        // 报语境错，`uplevel 1 self` 回调用帧才有效）。
        interp.oo.define_frame_depths.push(interp.frames.len());
        interp.oo.define_deleted.push(Default::default());
        let level0 = Value::from_list(&args[2..]).as_str().to_string();
        // 定义语境在定义命名空间上装扮 unknown 解析器（tclsh
        // TclOOUnknownDefinition 面）：词查找失败时按当前命名空间
        // 命令做唯一前缀匹配（oo-43.7 `spar` → sparkle）。
        let saved_unknown = interp.ns.ns_unknown.get(&ns_name).cloned();
        interp
            .ns
            .ns_unknown
            .insert(ns_name.clone(), "::oo::UnknownDefinition".to_string());
        let r = crate::interp::commands::namespace::dispatch_in_namespace_body(
            interp,
            &ns_name,
            &args[2..],
            level0.clone(),
            level0,
        );
        match saved_unknown {
            Some(v) => {
                interp.ns.ns_unknown.insert(ns_name.clone(), v);
            }
            None => {
                interp.ns.ns_unknown.remove(&ns_name);
            }
        }
        interp.oo.define_deleted.pop();
        interp.oo.define_frame_depths.pop();
        if let Some(saved) = saved_srcs {
            interp.cur_cmd_word_srcs = saved;
        }
        interp.oo.define_caller_ns = prev_caller;
        interp.current_namespace = prev;
        interp.oo.define_cmd_prefix = prev_prefix;
        interp.oo.define_stack.pop();
        r
    }
}

pub(super) extern "Rust" fn cmd_oo_objdefine(interp: &mut Interp, args: &[Value]) -> Result<Value> {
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
        Some(k) => k.to_string(),
        None => return Err(does_not_refer!(interp, true, &typed)),
    };
    if args.len() == 3 {
        let script = args[2].as_str().to_string();
        // caller-ns 捕获 — see cmd_oo_define.
        let caller_id = interp
            .oo
            .intern_name(interp.syms.borrow().get(interp.current_namespace));
        let prev_caller = core::mem::replace(&mut interp.oo.define_caller_ns, Some(caller_id));
        drop(script);
        let r = run_define_script(
            interp,
            DefineTarget::Object(canonical),
            &args[2],
            "object",
            2,
            args.len(),
            None,
        );
        interp.oo.define_caller_ns = prev_caller;
        r
    } else {
        // Multi-word form — see cmd_oo_define.（语境 ns = objdefine 语境
        // 的 TIP 524 解析——tclOO 的 TclOOObjDefObjCmd 同构。多词形词锚
        // 同 cmd_oo_define：MagicDefinitionInvoke 词位携带律。）
        interp
            .oo
            .define_stack
            .push(DefineTarget::Object(canonical.to_string()));
        let prev_prefix = interp
            .oo
            .define_cmd_prefix
            .replace(format!("oo::objdefine {}", typed));
        let prev = interp.current_namespace;
        let ns_name = resolve_defns_ns(interp, &canonical, false).ok_or_else(|| {
            crate::interp::commands::list::set_error_code(interp, ec::TCL_OO_MONKEY_BUSINESS);
            Error::Msg("no definition namespace available".to_string())
        })?;
        let mut new_ns = interp.syms.borrow_mut().intern(&ns_name);
        core::mem::swap(&mut interp.current_namespace, &mut new_ns);
        let caller_id = interp.oo.intern_name(interp.syms.borrow().get(prev));
        let prev_caller = core::mem::replace(&mut interp.oo.define_caller_ns, Some(caller_id));
        let saved_srcs = if interp.cur_cmd_word_srcs.len() == args.len() && args.len() > 2 {
            let sliced = interp.cur_cmd_word_srcs.offset_skip(2);
            Some(std::mem::replace(&mut interp.cur_cmd_word_srcs, sliced))
        } else {
            None
        };
        // 定义词上下文以**帧深**为界：多词形的词在调用方帧执行，
        // 嵌套 proc 里的 `self` 等定义词不再有效（oo-36.9：直接调用
        // 报语境错，`uplevel 1 self` 回调用帧才有效）。
        interp.oo.define_frame_depths.push(interp.frames.len());
        interp.oo.define_deleted.push(Default::default());
        let level0 = Value::from_list(&args[2..]).as_str().to_string();
        // 定义语境在定义命名空间上装扮 unknown 解析器（tclsh
        // TclOOUnknownDefinition 面）：词查找失败时按当前命名空间
        // 命令做唯一前缀匹配（oo-43.7 `spar` → sparkle）。
        let saved_unknown = interp.ns.ns_unknown.get(&ns_name).cloned();
        interp
            .ns
            .ns_unknown
            .insert(ns_name.clone(), "::oo::UnknownDefinition".to_string());
        let r = crate::interp::commands::namespace::dispatch_in_namespace_body(
            interp,
            &ns_name,
            &args[2..],
            level0.clone(),
            level0,
        );
        match saved_unknown {
            Some(v) => {
                interp.ns.ns_unknown.insert(ns_name.clone(), v);
            }
            None => {
                interp.ns.ns_unknown.remove(&ns_name);
            }
        }
        interp.oo.define_deleted.pop();
        interp.oo.define_frame_depths.pop();
        if let Some(saved) = saved_srcs {
            interp.cur_cmd_word_srcs = saved;
        }
        interp.oo.define_caller_ns = prev_caller;
        interp.current_namespace = prev;
        interp.oo.define_cmd_prefix = prev_prefix;
        interp.oo.define_stack.pop();
        r
    }
}

/// `::tcl::oo::def word ?arg...?` — hidden dispatcher behind the
/// definition-word procs.
pub(super) extern "Rust" fn cmd_oo_def(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(crate::interp::usage::wrong_args(
            "::tcl::oo::def",
            2,
            args.len(),
        ));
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
                interp.error_state.set_err_info(None);
                interp.error_state.stack.clear_calls();
                interp.error_state.stack.set_inner(None);
                interp.error_state.set_err_fresh(false);
                interp.error_state.set_err_from_subst(false);
                // The wrapper command (`::tcl::oo::def ...`) must not log
                // its own frame either; the definition-script harness
                // outside logs the real `method/constructor ...` command.
                interp.error_state.set_err_skip_log(true);
            }
            Err(e)
        }
    }
}

// ── the ::oo::define / ::oo::objdefine word commands ───────────────────

/// The context error tclsh prints for every definition word / slot command
/// invoked outside `oo::define`/`oo::objdefine`.
pub(super) const DEF_CONTEXT_ERR: &str = "this command may only be called from within the context of an ::oo::define or ::oo::objdefine command";

/// `::oo::define::<word>` / `::oo::objdefine::<word>` — the definition
/// words as native commands (tclsh's `info procs ::oo::define::*` is
/// empty).  Inside a definition context the word defers to the def
/// machinery; outside it, non-slot words check arity first (tclsh:
/// `::oo::define::constructor x` → wrong # args naming the invoked
/// command) and then raise the context error; slot words raise the
/// context error immediately.
pub(super) extern "Rust" fn cmd_oo_define_word(
    interp: &mut Interp,
    args: &[Value],
) -> Result<Value> {
    let key = args[0].as_str();
    let word = interp
        .oo
        .slot_words
        .get(key)
        .map(|w| w.to_string())
        .unwrap_or_else(|| key.rsplit("::").next().unwrap_or(key).to_string());
    if interp.oo.define_deleted.last().is_some_and(|set| {
        interp
            .oo
            .define_stack
            .last()
            .is_some_and(|t| set.contains(&def_target_name(t)))
    }) {
        crate::interp::commands::list::set_error_code(interp, ec::TCL_OO_MONKEY_BUSINESS);
        return Err(Error::Msg(
            "this command cannot be called when the object has been deleted".to_string(),
        ));
    }
    let frame_in_context = interp
        .oo
        .define_frame_depths
        .last()
        .is_some_and(|d| *d == interp.frames.len());
    if interp.oo.define_stack.is_empty() || !frame_in_context {
        // P-D：语境外按谱判元数——`context_first` 词（constructor/
        // destructor）语境检查先于元数（一律语境错误）；其余列名词元数
        // 合格才落语境错误；未列名词直接语境错误。语境错误带
        // `TCL OO MONKEY_BUSINESS`（tclsh 实测）。
        let n = args.len() - 1;
        if let Some(spec) = def_word_spec(&word) {
            if !spec.context_first && spec.arity_bad(n) {
                return Err(Error::wrong_args_with_usage(
                    key,
                    spec.min + 1,
                    args.len(),
                    spec.usage,
                ));
            }
        }
        crate::interp::commands::list::set_error_code(interp, ec::TCL_OO_MONKEY_BUSINESS);
        return Err(Error::Msg(DEF_CONTEXT_ERR.to_string()));
    }
    // 类侧词误用裁决（tclOODefineCmds.c ReportAbuse / oo-1.7 / oo-13.11）：
    // ::oo::define 族词（clientData = NULL 的类侧注册——脚本形经当前
    // 定义 ns ::oo::define 解析，args[0] 是裸词，族别按当前 ns 判）在
    // 没有类 guts 的定义语境里被调用 → "attempt to misuse API"。对象
    // 目标（oo::objdefine / self 语境）与**中途脱类的类目标**（self
    // class oo::object 删 guts 后的后续类侧词，oPtr->classPtr == NULL
    // 同路）都命中。
    {
        let cur_ns = interp
            .syms
            .borrow()
            .get(interp.current_namespace)
            .to_string();
        let class_side = key.starts_with("::oo::define::") || cur_ns == "::oo::define";
        if class_side {
            let misuse = match interp.oo.define_stack.last() {
                Some(DefineTarget::Object(_)) => true,
                Some(DefineTarget::Class(c)) => !interp.oo.is_class(c.as_str()),
                None => false,
            };
            if misuse {
                crate::interp::commands::list::set_error_code(interp, ec::TCL_OO_MONKEY_BUSINESS);
                return Err(Error::Msg("attempt to misuse API".to_string()));
            }
        }
    }
    run_def_word(interp, &word, &args[1..])
}

/// GetClassInOuterContext（tclOODefineCmds.c）：定义调用方 ns 解析类
/// （`define_caller_ns` 单源；`::` 绝对名直达）。失败剥错返回 None
/// （Slot_ResolveClass 的「失败原样返回词」面）。
pub(super) fn resolve_object_key_in_outer_context(interp: &Interp, typed: &str) -> Option<String> {
    let outer = interp
        .oo
        .define_caller_ns
        .map(|id| interp.oo.name_of(id).to_string())
        .unwrap_or_else(|| {
            interp
                .syms
                .borrow()
                .get(interp.current_namespace)
                .to_string()
        });
    resolve_object_key_id_in(interp, &outer, typed).map(|id| interp.oo.name_of(id).to_string())
}

pub(super) fn resolve_class_in_outer_context(interp: &Interp, typed: &str) -> Option<String> {
    resolve_object_key_in_outer_context(interp, typed).filter(|k| interp.oo.is_class(k))
}

/// 槽存储读取（SlotAccessor Getter / ClassFilter_Get 系）：当前定义
/// 语境目标的对应槽位。语境已在 dispatch 臂校验。
pub(super) fn slot_read_storage(
    interp: &Interp,
    target: &DefineTarget,
    word: &str,
) -> Result<Value> {
    let items: Vec<String> = match (word, target) {
        ("filter", DefineTarget::Class(c)) => interp
            .oo
            .class_of(c)
            .map(|cl| cl.filters.clone())
            .unwrap_or_default(),
        ("filter", DefineTarget::Object(o)) => interp
            .oo
            .obj_get(o)
            .map(|ob| ob.filters().to_vec())
            .unwrap_or_default(),
        ("mixin", DefineTarget::Class(c)) => interp
            .oo
            .class_of(c)
            .map(|cl| cl.mixins.clone())
            .unwrap_or_default(),
        ("mixin", DefineTarget::Object(o)) => interp
            .oo
            .obj_get(o)
            .map(|ob| ob.mixins().to_vec())
            .unwrap_or_default(),
        ("superclass", DefineTarget::Class(c)) => interp
            .oo
            .class_of(c)
            .map(|cl| cl.superclasses.clone())
            .unwrap_or_default(),
        // Get 与 Set 同面判 IsPrivateDefine（oracle ClassVars_Get/Set
        // 的对称分支）——private 语境的 -append 组合读 private 名单
        //（oo_features91 钉形：`variable x; private variable y` 的
        // 追加段不串档）。
        ("variable", DefineTarget::Class(c)) => {
            let priv_ctx = interp.oo.define_private;
            interp
                .oo
                .class_of(c)
                .map(|cl| {
                    if priv_ctx {
                        cl.private_variables.clone()
                    } else {
                        cl.variables.to_vec()
                    }
                })
                .unwrap_or_default()
        }
        ("variable", DefineTarget::Object(o)) => {
            let priv_ctx = interp.oo.define_private;
            interp
                .oo
                .obj_get(o)
                .map(|ob| {
                    if priv_ctx {
                        ob.private_variables().to_vec()
                    } else {
                        ob.variables_opt().map(|v| v.to_vec()).unwrap_or_default()
                    }
                })
                .unwrap_or_default()
        }
        // TIP 558 可配置属性槽（tclOODefineCmds.c Configurable_*_Get）：
        // readable/writable × class/object 四面——原始列（注册拼写序，
        // 显示排序在 info 面做）。
        ("readableproperties", DefineTarget::Class(c)) => interp
            .oo
            .class_of(c)
            .map(|cl| cl.properties.readable.clone())
            .unwrap_or_default(),
        ("writableproperties", DefineTarget::Class(c)) => interp
            .oo
            .class_of(c)
            .map(|cl| cl.properties.writable.clone())
            .unwrap_or_default(),
        ("objreadableproperties", DefineTarget::Object(o)) => interp
            .oo
            .obj_get(o)
            .map(|ob| {
                ob.properties()
                    .map(|p| p.readable.clone())
                    .unwrap_or_default()
            })
            .unwrap_or_default(),
        ("objwritableproperties", DefineTarget::Object(o)) => interp
            .oo
            .obj_get(o)
            .map(|ob| {
                ob.properties()
                    .map(|p| p.writable.clone())
                    .unwrap_or_default()
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    Ok(Value::from_list(
        &items.iter().map(|v| Value::from_str(v)).collect::<Vec<_>>(),
    ))
}

/// 槽存储写入（SlotAccessor Setter / ClassFilter_Set 系）+ 验证面：
/// mixin/superclass = 类性检查 + 自混/环守卫 + 一次性守卫
///（`class should only be a direct mixin/superclass once`，oo-14.9/
/// 10 钉形）；variable = 名字合法性（`invalid declared variable
/// name`）；superclass 空 = 重置 ::oo::object（D-40⑥ 钉形）。
pub(super) fn slot_write_storage(
    interp: &mut Interp,
    target: &DefineTarget,
    word: &str,
    items: Vec<String>,
) -> Result<()> {
    match word {
        "filter" => {
            match target {
                DefineTarget::Class(c) => {
                    if let Some(cl) = interp.oo.class_of_mut(c) {
                        cl.filters = items;
                    }
                }
                DefineTarget::Object(o) => {
                    if let Some(ob) = interp.oo.obj_get_mut(o) {
                        ob.extra_mut().filters = items;
                    }
                }
            }
            bump_mutation_stamp(interp);
        }
        "mixin" | "superclass" => {
            // 逐项解析类（Set 收到的是已 Resolve 的词——Slot_ResolveClass
            // 失败时原样返回，类性在此裁决：可解析非类 → `may only mix
            // in classes`；不可解析 → does-not-refer（oo-33 钉形）。
            let mut canon: Vec<String> = Vec::new();
            for typed in &items {
                // Slot_ResolveClass = GetClassInOuterContext：相对名按
                // 定义调用方 ns 解析，再落全局回退（oo-2.8：
                // `namespace eval k {oo::class create t {superclass s}}`）。
                let key = match resolve_object_key_in_outer_context(interp, typed) {
                    Some(k) => k,
                    None => {
                        return Err(does_not_refer!(interp, true, typed));
                    }
                };
                if !interp.oo.is_class(&key) {
                    crate::interp::commands::list::set_error_code(
                        interp,
                        &ec::lookup_class(&typed),
                    );
                    return Err(Error::Msg(if word == "mixin" {
                        "may only mix in classes".to_string()
                    } else {
                        "only a class can be a superclass".to_string()
                    }));
                }
                canon.push(key);
            }
            let target_name = def_target_name(target);
            if word == "mixin" {
                // 直混自身守卫（ClassMixin_Set 专属；oo-13.7 机制映射）
                // + 一次性守卫（oo-14.9/10）+ 间接环守卫。
                if canon.iter().any(|c| c == &target_name)
                    && matches!(target, DefineTarget::Class(_))
                {
                    crate::interp::commands::list::set_error_code(interp, ec::TCL_OO_SELF_MIXIN);
                    return Err(Error::Msg("may not mix a class into itself".to_string()));
                }
                // 一次性守卫（oo-14.9/10）：Set 收到的是**合成后全列**
                //（Get 段 + 追加段）——重复裁决 = 列内重复（`mixin
                // -append A` 时 A 已在 Get 段回显 → 全列两席，同报）。
                for i in 1..canon.len() {
                    if canon[..i].contains(&canon[i]) {
                        crate::interp::commands::list::set_error_code(
                            interp,
                            ec::TCL_OO_REPETITIOUS,
                        );
                        return Err(Error::Msg(
                            "class should only be a direct mixin once".to_string(),
                        ));
                    }
                }
                if let DefineTarget::Class(cname) = &target {
                    let mut seen: Vec<String> = Vec::new();
                    let mut frontier = canon.clone();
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
                            if let Some(cls) = interp.oo.class_of(c) {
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
                        crate::interp::commands::list::set_error_code(
                            interp,
                            ec::TCL_OO_SELF_MIXIN,
                        );
                        return Err(Error::Msg("may not mix a class into itself".to_string()));
                    }
                }
                match target {
                    DefineTarget::Class(c) => {
                        if let Some(cl) = interp.oo.class_of_mut(c) {
                            cl.mixins = canon;
                        }
                    }
                    DefineTarget::Object(o) => {
                        if let Some(ob) = interp.oo.obj_get_mut(o) {
                            ob.extra_mut().mixins = canon;
                        }
                    }
                }
            } else {
                // superclass：环 + 一次性守卫 + 空 = ::oo::object（D-40⑥）
                // + delegate 超类跟随。
                for c in &canon {
                    if c == &target_name || linearize(interp, c).contains(&target_name) {
                        crate::interp::commands::list::set_error_code(
                            interp,
                            ec::TCL_OO_CIRCULARITY,
                        );
                        return Err(Error::Msg(
                            "attempt to form circular dependency graph".to_string(),
                        ));
                    }
                }
                // 一次性守卫：合成后全列的列内重复裁决（同 mixin 律）。
                for i in 1..canon.len() {
                    if canon[..i].contains(&canon[i]) {
                        crate::interp::commands::list::set_error_code(
                            interp,
                            ec::TCL_OO_REPETITIOUS,
                        );
                        return Err(Error::Msg(
                            "class should only be a direct superclass once".to_string(),
                        ));
                    }
                }
                let mut supers = canon.clone();
                if let DefineTarget::Class(name) = &target {
                    if supers.is_empty() {
                        // A metaclass (its chain reaches ::oo::class)
                        // resets to ::oo::class; ordinary classes to
                        // ::oo::object (oo-35.1/35.2).
                        let was_meta = class_hierarchy_contains(interp, name, "::oo::class");
                        supers.push(if was_meta {
                            "::oo::class".to_string()
                        } else {
                            "::oo::object".to_string()
                        });
                    }
                    // D4：委托超类跟随**不**在此落——oracle 的
                    // SetDelegateSuperclasses 只在类构造出口
                    // （PostClassConstructor/MixinClassDelegates）跑一次，
                    // 事后 `oo::define {superclass …}` 不重补丁（oo_del1
                    // d6-redefine-norepatch 钉形：委托超类保留旧委托）。
                    if let Some(c) = interp.oo.class_of_mut(name) {
                        c.superclasses = supers.clone();
                    }
                }
            }
            bump_mutation_stamp(interp);
        }
        "variable" => {
            // 名字合法性先行（tclsh 加零名字——ValidateAll 同律）。
            for name in &items {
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
            // Bug 3396896（oo-27.21/22 钉形）：variable 槽的 Set =
            // 存原列表 + **读取面去重**（ClassVars_Get 的 uniqueify——
            // -append 的 Get→append→Set 与 -set 的直 Set 在同一存储上
            // 单源：op7 钉形 -set = 换名单，bare/-append = 追加后去
            // 重）。TIP500 private 语境（IsPrivateDefine）→
            // private_variables 名单（oo-38.2 钉形：标准清单不列）。
            let mut uniq: Vec<String> = Vec::new();
            for name in items {
                if !uniq.contains(&name) {
                    uniq.push(name);
                }
            }
            let in_private_ctx = interp.oo.define_private;
            match target {
                DefineTarget::Class(c) => {
                    if let Some(cl) = interp.oo.class_of_mut(c) {
                        if in_private_ctx {
                            for name in uniq {
                                if !cl.private_variables.contains(&name) {
                                    cl.private_variables.push(name);
                                }
                            }
                        } else {
                            cl.variables = uniq.into();
                        }
                    }
                }
                DefineTarget::Object(o) => {
                    if let Some(ob) = interp.oo.obj_get_mut(o) {
                        let ex = ob.extra_mut();
                        if in_private_ctx {
                            for name in uniq {
                                if !ex.private_variables.contains(&name) {
                                    ex.private_variables.push(name);
                                }
                            }
                        } else {
                            ex.variables = Some(uniq.into());
                        }
                    }
                }
            }
            bump_mutation_stamp(interp);
        }
        "readableproperties"
        | "writableproperties"
        | "objreadableproperties"
        | "objwritableproperties" => {
            // Configurable_*_Set（TclOOInstall*Properties 面）：**整列
            // 替换**（SetPropertyList 的去重保序面——非逐名改旗）。
            let readable = word.contains("readable");
            match target {
                DefineTarget::Class(c) => {
                    if let Some(cl) = interp.oo.class_of_mut(c) {
                        cl.properties.set_list(readable, items);
                    }
                }
                DefineTarget::Object(o) => {
                    if let Some(ob) = interp.oo.obj_get_mut(o) {
                        ob.extra_mut().properties.set_list(readable, items);
                    }
                }
            }
            bump_mutation_stamp(interp);
        }
        _ => {}
    }
    Ok(())
}

/// The slot objects (`::oo::define::variable` etc — instances of
/// `::oo::Slot`).  oo-34 机制映射：slot 词命令 = slot **对象命令**
///（TclOOObjectCmdCore 同构）——方法词经正常分派走 ::oo::Slot 类链
///（操作词）或自有 Get/Set/Resolve 适配器；无方法词 = FORCE_UNKNOWN
///（Slot_Unknown → --default-operation）。定义语境只是 Get/Set 适配器
/// 的存储前提，不再在本入口改写。
pub(super) extern "Rust" fn cmd_oo_slot(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let typed = args[0].as_str();
    // 调用词解析：定义脚本内裸词（args[0] = "filter" 等无限定形）按
    // 当前 ns 落到对应 slot 对象命令（::oo::define / ::oo::objdefine）。
    let key = if interp.oo.obj_contains(typed) {
        typed.to_string()
    } else {
        let tail = typed.rsplit("::").next().unwrap_or(typed);
        let cur_ns = interp
            .syms
            .borrow()
            .get(interp.current_namespace)
            .to_string();
        if cur_ns == "::oo::objdefine" {
            format!("::oo::objdefine::{}", tail)
        } else {
            format!("::oo::define::{}", tail)
        }
    };
    if args.len() < 2 {
        // FORCE_UNKNOWN（TclOOObjectCmdCore objc<2 臂）：unknown 链
        //（Slot_Unknown → 缺省操作）。
        return invoke_unknown_chain(interp, &key, typed, false, None, 1);
    }
    let method = args[1].as_str();
    let typed_val = args[0].clone();
    let mv = args[1].clone();
    invoke_method(
        interp,
        &key,
        method,
        &mv,
        &args[2..],
        &key,
        &typed_val,
        false,
        None,
    )
}

/// def_dispatch 的调用外壳。错误面三修②：多词形（`oo::define C mixin
/// …`，define_cmd_prefix 在场）的 oracle 帧形是**单一外层帧**
/// `while executing "oo::define C <word> …"`——直抛的槽错误（mixin/
/// superclass/deletemethod/… 的查找失败、self-mix、constructor 元数）
/// 在 rtcl 本就不落内层帧，外层语句帧即 oracle 形（旧代码在此的
/// ::tcl::oo::def 漏斗式抑制/清除恰好把外层帧吞掉，已撤）。带子语境
/// 求值的词（private <script>、self <script>）的内层帧 + 子语境出口
/// 标记照 oracle 保留——清除会连它们一起抹掉（pw1/s1 实测）。
pub(super) fn run_def_word(interp: &mut Interp, word: &str, rest: &[Value]) -> Result<Value> {
    def_dispatch(interp, word, rest)
}

/// `::oo::UnknownDefinition` — tclsh's unknown-command handler for the
/// ::oo::define / ::oo::objdefine namespaces (tclOODefineCmds.c
/// TclOOUnknownDefinition，tclOO.c InitFoundation 的
/// Tcl_SetNamespaceUnknownHandler 注册；oo-1.11-1.16 缩写机制的机制面）。
/// 语义：定义语境未开 → 语境错误；否则在**当前命名空间**（发生查找
/// 失败处）的命令表上做**唯一前缀匹配**，命中即以全名重派
/// （`oo::define c {super …}` → superclass）；零/多命中 → `invalid
/// command name "<sought>"`（TCL LOOKUP COMMAND）。
pub(super) extern "Rust" fn cmd_oo_unknown_definition(
    interp: &mut Interp,
    args: &[Value],
) -> Result<Value> {
    if args.len() < 2 {
        crate::interp::commands::list::set_error_code(interp, ec::TCL_OO_BAD_UNKNOWN);
        return Err(Error::Msg("bad call of unknown handler".to_string()));
    }
    if interp.oo.define_deleted.last().is_some_and(|set| {
        interp
            .oo
            .define_stack
            .last()
            .is_some_and(|t| set.contains(&def_target_name(t)))
    }) {
        crate::interp::commands::list::set_error_code(interp, ec::TCL_OO_MONKEY_BUSINESS);
        return Err(Error::Msg(
            "this command cannot be called when the object has been deleted".to_string(),
        ));
    }
    let frame_in_context = interp
        .oo
        .define_frame_depths
        .last()
        .is_some_and(|d| *d == interp.frames.len());
    if interp.oo.define_stack.is_empty() || !frame_in_context {
        crate::interp::commands::list::set_error_code(interp, ec::TCL_OO_MONKEY_BUSINESS);
        return Err(Error::Msg(DEF_CONTEXT_ERR.to_string()));
    }
    let sought = args[1].as_str();
    let no_match = |interp: &mut Interp| -> Error {
        crate::interp::commands::list::set_error_code(interp, &ec::lookup_command(&sought));
        Error::InvalidCommand {
            name: sought.to_string(),
        }
    };
    if sought.is_empty() || sought.contains("::") {
        return Err(no_match(interp));
    }
    let cur_ns = interp
        .syms
        .borrow()
        .get(interp.current_namespace)
        .to_string();
    let prefix = format!("{cur_ns}::");
    let mut matches: Vec<String> = Vec::new();
    // 当前命名空间自有命令（qualified 单段尾键）——tclsh 的 nsPtr->
    // cmdTable；rtcl 的四 facet 表按键前缀过滤等价。rtcl 扩展的隐藏
    // 命令（::oo::define::property）不在 oracle 表内，一并摘除。
    let consider = |key: &str, matches: &mut Vec<String>| {
        if let Some(tail) = key.strip_prefix(prefix.as_str()) {
            if !tail.contains("::") && !interp.oo.oo_hidden_ns_cmds.contains(key) {
                if tail.starts_with(sought) && !matches.contains(&tail.to_string()) {
                    matches.push(tail.to_string());
                }
            }
        }
    };
    {
        let cmds = &interp.cmd;
        for key in cmds.proc_keys() {
            consider(key, &mut matches);
        }
        for key in cmds.builtin_keys() {
            consider(key, &mut matches);
        }
        for key in cmds.ensemble_keys() {
            consider(key, &mut matches);
        }
        for key in cmds.object_keys() {
            consider(key, &mut matches);
        }
        for key in cmds.alias_keys() {
            consider(key, &mut matches);
        }
    }
    if matches.len() != 1 {
        return Err(no_match(interp));
    }
    let full = format!("{prefix}{}", matches[0]);
    let mut a: Vec<Value> = Vec::with_capacity(args.len());
    a.push(Value::from_str(&full));
    a.extend_from_slice(&args[2..]);
    interp.dispatch_values(&a)
}

// ── definition words ───────────────────────────────────────────────────

pub(super) fn parse_param_list(
    interp: &mut Interp,
    text: &str,
) -> Result<Vec<(String, Option<String>)>> {
    let items = Value::from_str(text)
        .as_list()
        .unwrap_or_else(|| vec![Value::from_str(text)]);
    let mut specs: Vec<(String, Option<String>)> = Vec::new();
    let formal_error = |interp: &mut Interp, msg: String| -> Result<()> {
        crate::interp::commands::list::set_error_code(
            interp,
            ec::TCL_OPERATION_PROC_FORMALARGUMENTFORMAT,
        );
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
                // perf-lint:expect(PERF012, reason = "cold message construction")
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
                        // perf-lint:expect(PERF012, reason = "cold parameter-validation error construction")
                        format!("formal parameter \"{}\" is an array element", name),
                    )?;
                }
            } else if bytes[i] == b':' && bytes.get(i + 1) == Some(&b':') {
                formal_error(
                    interp,
                    // perf-lint:expect(PERF012, reason = "cold parameter-validation error construction")
                    format!("formal parameter \"{}\" is not a simple name", name),
                )?;
            }
            i += 1;
        }
        if parts.len() == 2 {
            specs.push((
                parts[0].as_str().to_string(),
                Some(parts[1].as_str().to_string()),
            ));
        } else {
            specs.push((parts[0].as_str().to_string(), None));
        }
    }
    Ok(specs)
}

/// `Tcl_GetIndexFromObj`: exact match first, then a unique prefix;
/// ambiguous or unknown words raise tclsh's `export flag` message with
/// `TCL LOOKUP INDEX {export flag} <word>`.
pub(super) fn parse_export_flag(interp: &mut Interp, word: &str) -> Result<bool> {
    const MODES: [&str; 3] = ["-export", "-private", "-unexport"];
    if let Some(m) = MODES.iter().find(|m| **m == word) {
        return Ok(*m == "-export");
    }
    let hits: Vec<&str> = MODES
        .iter()
        .filter(|m| m.starts_with(word))
        .copied()
        .collect();
    if hits.len() == 1 {
        return Ok(hits[0] == "-export");
    }
    let kind = if hits.is_empty() { "bad" } else { "ambiguous" };
    crate::interp::commands::list::set_error_code(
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

pub(super) fn name_exports(name: &str) -> bool {
    matches!(name.as_bytes().first(), Some(c) if c.is_ascii_lowercase())
}

/// Record an `export`/`unexport` mention of a name with no own method
/// (the target's mentioned bookkeeping list).
pub(super) fn record_mention(interp: &mut Interp, target: &DefineTarget, name: &str) {
    let own = take_method_place(interp, target, name);
    if own {
        return;
    }
    match target {
        DefineTarget::Class(c) => {
            if let Some(cl) = interp.oo.class_of_mut(c) {
                if !cl.mentioned.iter().any(|m| m == name) {
                    cl.mentioned.push(name.to_string());
                }
            }
        }
        DefineTarget::Object(o) => {
            if let Some(ob) = interp.oo.obj_get_mut(o.as_str()) {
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
pub(super) fn take_mention(interp: &mut Interp, target: &DefineTarget, name: &str) -> bool {
    match target {
        DefineTarget::Class(c) => {
            if let Some(cl) = interp.oo.class_of_mut(c) {
                if let Some(p) = cl.mentioned.iter().position(|m| m == name) {
                    cl.mentioned.remove(p);
                    return true;
                }
            }
        }
        DefineTarget::Object(o) => {
            if let Some(ob) = interp.oo.obj_get_mut(o.as_str()) {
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
pub(super) fn take_method_place(interp: &mut Interp, target: &DefineTarget, name: &str) -> bool {
    match target {
        DefineTarget::Class(c) => interp
            .oo
            .obj_get(c)
            .map(|o| {
                o.as_class()
                    .is_some_and(|cl| cl.methods.iter().any(|(n, _)| n == name))
                    || o.methods().iter().any(|(n, _)| n == name)
            })
            .unwrap_or(false),
        DefineTarget::Object(o) => interp
            .oo
            .obj_get(o.as_str())
            .map(|ob| ob.methods().iter().any(|(n, _)| n == name))
            .unwrap_or(false),
    }
}

/// 定义词的元数/语境谱（P-D）：`method`/`forward`/`export` 在语境外先查
/// 定义词的元数/语境/目标先序谱（P-D）：
/// - `context_first == false`（method/forward/export/unexport/deletemethod/
///   renamemethod）：语境外先查元数、元数合格才落语境错误；
/// - `context_first == true`（constructor/destructor/superclass/
///   definitionnamespace/self/private/mixin/variable/filter）：语境外一律先报语境错误；
/// - `class_only == true`：仅允许类目标，对象目标先于元数报 `invalid command name`；
/// - `root_guard_first == true`（definitionnamespace）：语境内根类锁检查先于元数；
/// - `obj_max`（self）：对象目标收紧最大元数（仅允许无参）。
/// 「语境直调」与「def_dispatch」两处共用此表，不再各写一份 arity/target 分支。
#[derive(Clone, Copy)]
pub(super) struct DefWordSpec {
    min: usize,
    max: Option<usize>,
    bad_arity: Option<usize>,
    usage: &'static str,
    context_first: bool,
    class_only: bool,
    root_guard_first: bool,
    obj_max: Option<usize>,
}

impl DefWordSpec {
    const fn simple(
        min: usize,
        max: Option<usize>,
        usage: &'static str,
        context_first: bool,
    ) -> Self {
        Self {
            min,
            max,
            bad_arity: None,
            usage,
            context_first,
            class_only: false,
            root_guard_first: false,
            obj_max: None,
        }
    }

    #[inline]
    fn arity_bad(&self, n: usize) -> bool {
        n < self.min || self.max.map_or(false, |m| n > m) || self.bad_arity == Some(n)
    }

    #[inline]
    fn arity_bad_for_target(&self, n: usize, is_obj: bool) -> bool {
        let max = if is_obj {
            self.obj_max.or(self.max)
        } else {
            self.max
        };
        n < self.min || max.map_or(false, |m| n > m) || self.bad_arity == Some(n)
    }
}

pub(super) fn def_word_spec(word: &str) -> Option<DefWordSpec> {
    Some(match word {
        "method" => DefWordSpec::simple(3, Some(4), "name ?option? args body", false),
        "forward" => DefWordSpec::simple(2, None, "name cmdName ?arg ...?", false),
        "export" => DefWordSpec::simple(1, None, "name ?name ...?", false),
        "unexport" => DefWordSpec::simple(1, None, "name ?name ...?", false),
        "deletemethod" => DefWordSpec::simple(1, None, "name ?name ...?", false),
        "renamemethod" => DefWordSpec::simple(2, Some(2), "oldName newName", false),
        "classmethod" => DefWordSpec {
            class_only: true,
            bad_arity: Some(2),
            ..DefWordSpec::simple(1, Some(3), "name ?args body?", false)
        },
        "initialise" | "initialize" => DefWordSpec {
            class_only: true,
            ..DefWordSpec::simple(1, Some(1), "body", false)
        },
        "constructor" => DefWordSpec {
            class_only: true,
            ..DefWordSpec::simple(2, Some(2), "arguments body", true)
        },
        "destructor" => DefWordSpec {
            class_only: true,
            ..DefWordSpec::simple(1, Some(1), "body", true)
        },
        "superclass" => DefWordSpec {
            class_only: true,
            ..DefWordSpec::simple(0, None, "?className ...?", true)
        },
        "definitionnamespace" => DefWordSpec {
            class_only: true,
            root_guard_first: true,
            ..DefWordSpec::simple(1, Some(2), "?kind? namespace", true)
        },
        "self" => DefWordSpec {
            obj_max: Some(0),
            ..DefWordSpec::simple(0, None, "", true)
        },
        "private" | "mixin" | "variable" | "filter" => DefWordSpec::simple(0, None, "", true),
        _ => return None,
    })
}

/// Apply a definition word to the open definition target.
pub(super) fn def_dispatch(interp: &mut Interp, word: &str, rest: &[Value]) -> Result<Value> {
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
    // P-D：目标限制、根类保护与元数判定统一在入口按谱执行。
    if let Some(spec) = def_word_spec(word) {
        let is_obj = matches!(target, DefineTarget::Object(_));
        if spec.class_only && is_obj {
            return Err(Error::invalid_command(word));
        }
        if spec.root_guard_first
            && matches!(
                def_target_name(&target).as_str(),
                "::oo::object" | "::oo::class"
            )
        {
            crate::interp::commands::list::set_error_code(interp, ec::TCL_OO_MONKEY_BUSINESS);
            return Err(Error::Msg(
                "may not modify the definition namespace of the root classes".to_string(),
            ));
        }
        if spec.arity_bad_for_target(rest.len(), is_obj) {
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
            // X15/info-frame 定义点锚定（oo-22 机制映射；proc.rs
            // body_provenance 同源）：体词 = 命令词序 [defcmd, …rest] 的
            // 第 rest.len() 位（0 基，含命令头），字面量词 → 文件 + 绝
            // 对基线。rtcl 的 ProcDef.src_file 缺席 = type proc 形（
            // oracle 非文件面同形）。
            let body_val = &rest[arg_idx + 1];
            let (prov_file, prov_line, _src_anchored) =
                crate::interp::commands::proc::body_provenance(
                    interp,
                    rest.len(),
                    body_val,
                    rest.len() + 1,
                );
            let src = prov_file.map(|f| (f, prov_line));
            let def = MethodDef {
                params: params.into(),
                body: interp.oo.intern_name(body_val.as_str()),
                exported,
                // TIP 500：private 语境 / -private 旗标 = TRUE_PRIVATE_METHOD。
                private: interp.oo.define_private
                    || (!exported && rest.len() == 4 && { matches!(rest[1].as_str(), "-private") }),
                kind: MethodKind::Tcl,
                proc_memo: fresh_memo(),
                head_cache: RefCell::new(None),
                src,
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
                private: interp.oo.define_private,
                kind: MethodKind::Forward {
                    cmd: rest[1].as_str().to_string(),
                    prefix: rest[2..].iter().map(|v| v.as_str().to_string()).collect(),
                },
                proc_memo: fresh_memo(),
                head_cache: RefCell::new(None),
                src: None,
            };
            set_method(interp, &target, &name, def)
        }
        "constructor" => {
            // 构造器 body **恰为空串**时 tclsh 根本不定义构造器（`info
            // class constructor` 返回空、默认构造器接受任意实参），并清除
            // 既有定义；body 非空（含仅空格/`;`）则与 method 同规校验
            // （定义期报 `formal parameter ... is an array element`，EC
            // TCL OPERATION PROC FORMALARGUMENTFORMAT）。
            if rest[1].as_str().is_empty() {
                if let DefineTarget::Class(name) = &target {
                    if let Some(c) = interp.oo.class_of_mut(name) {
                        c.constructor = None;
                    }
                }
                bump_mutation_stamp(interp);
                return Ok(Value::empty());
            }
            let params = parse_param_list(interp, rest[0].as_str())?;
            let body_id = interp.oo.intern_name(rest[1].as_str());
            let ctor_private = interp.oo.define_private;
            if let DefineTarget::Class(name) = target {
                if let Some(c) = interp.oo.class_of_mut(&name) {
                    c.constructor = Some(MethodDef {
                        params: params.into(),
                        body: body_id,
                        exported: false,
                        private: ctor_private,
                        kind: MethodKind::Tcl,
                        proc_memo: fresh_memo(),
                        head_cache: RefCell::new(None),
                        src: None,
                    });
                }
            }
            bump_mutation_stamp(interp);
            Ok(Value::empty())
        }
        "destructor" => {
            let body_id = interp.oo.intern_name(rest[0].as_str());
            let dtor_private = interp.oo.define_private;
            if let DefineTarget::Class(name) = target {
                if let Some(c) = interp.oo.class_of_mut(&name) {
                    c.destructor = Some(MethodDef {
                        params: Vec::new().into(),
                        body: body_id,
                        exported: false,
                        private: dtor_private,
                        kind: MethodKind::Tcl,
                        proc_memo: fresh_memo(),
                        head_cache: RefCell::new(None),
                        src: None,
                    });
                }
            }
            bump_mutation_stamp(interp);
            Ok(Value::empty())
        }
        "mixin" | "superclass" | "variable" | "filter" => {
            // oo-34 机制单源（2026-12-10）：slot 定义词面 = 对应 slot
            // 对象命令的转调（TclOOObjectCmdCore 同构）——操作语义
            //（-append/-clear/…、缺省操作、mixin/superclass 的 -set
            // 缺省）全部单源于 ::oo::Slot 的 methodtype 级槽机制；存
            // 储与验证在 SlotAccessor Set（slot_write_storage）。
            let obj_key = match target {
                DefineTarget::Class(_) => format!("::oo::define::{}", word),
                DefineTarget::Object(_) => format!("::oo::objdefine::{}", word),
            };
            let typed_val = Value::from_str(&obj_key);
            if rest.is_empty() {
                // FORCE_UNKNOWN（objc<2 臂）。
                return invoke_unknown_chain(interp, &obj_key, &obj_key, false, None, 1);
            }
            let mv = rest[0].clone();
            return invoke_method(
                interp,
                &obj_key,
                rest[0].as_str(),
                &mv,
                &rest[1..],
                &obj_key,
                &typed_val,
                false,
                None,
            );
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
                            if let Some(c) = interp.oo.class_of_mut(name) {
                                if !c.hidden.iter().any(|h| h == arg.as_str()) {
                                    c.hidden.push(arg.as_str().to_string());
                                }
                            }
                        }
                        DefineTarget::Object(name) => {
                            if let Some(o) = interp.oo.obj_get_mut(name.as_str()) {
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
                    return Err(Error::Msg(format!(
                        "method {} does not exist",
                        arg.as_str()
                    )));
                }
                delete_method(interp, &target, arg.as_str());
            }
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
            // 无参 → 当前定义目标名；对象目标带参已在入口谱按 obj_max=0 拒绝。
            if rest.is_empty() {
                return Ok(Value::from_str(&def_target_name(&target)));
            }
            if let DefineTarget::Class(cname) = target {
                let obj_target = DefineTarget::Object(cname.clone());
                // D4（委托子系统：定义栈严格平衡——此前「顶位改写 + 事后
                // 重推」每次 self 泄漏一条 Object 条目（run_define_script
                // 只弹自己推的那条），oo_del1 d6 钉形经 info frame 面
                // 显形）：摘出类目标、内层自平衡、出口原样压回——错误
                // 路径同样无残渣。
                let outer_target = interp
                    .oo
                    .define_stack
                    .pop()
                    .unwrap_or_else(|| obj_target.clone());
                // TclOODefineSelfObjCmd（oo-18.8/18.10/18.12 机制面）：
                // 单参形（objc==2）= objv[1] 整体作为**脚本**在 objdefine
                // 语境求值（TclEvalObjEx）；多参形 = MagicDefinitionInvoke
                // ——**单条命令**（FindCommand 缩写头 + 余词）派发，不组
                // 脚本。此前两种形都组脚本（单参形把 braced 词再列表化
                // ——`self {forw a b}` 被当单命令名 `{forw a b}` 派发）。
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
                let r = if rest.len() == 1 {
                    run_define_script(interp, obj_target, &rest[0], "class object", 1, 2, None)
                } else {
                    // 多词形：单命令派发（无脚本出口帧——tclsh 的
                    // MagicDefinitionInvoke 形）。目标顶位在栈（对象目标
                    // ——内层定义词的存储位读取走 define_stack.last）。
                    match resolve_defns_ns(interp, &cname, false) {
                        None => {
                            interp.oo.define_stack.push(outer_target);
                            crate::interp::commands::list::set_error_code(
                                interp,
                                ec::TCL_OO_MONKEY_BUSINESS,
                            );
                            return Err(Error::Msg(
                                "no definition namespace available".to_string(),
                            ));
                        }
                        Some(ns_name) => {
                            interp.oo.define_stack.push(obj_target.clone());
                            let prev = interp.current_namespace;
                            let mut new_ns = interp.syms.borrow_mut().intern(&ns_name);
                            core::mem::swap(&mut interp.current_namespace, &mut new_ns);
                            let r = interp.dispatch_values(rest);
                            interp.current_namespace = prev;
                            interp.oo.define_stack.pop();
                            r
                        }
                    }
                };
                interp.oo.define_cmd_prefix = prev_prefix;
                // 内层已自平衡（run_define_script 弹自己推的目标/多词形
                // 显式弹）——恢复类目标（外层 define 脚本还开着）。
                interp.oo.define_stack.push(outer_target);
                return r;
            }
            Ok(Value::empty())
        }
        "class" => {
            // TclOODefineClassObjCmd（oo-13 改类机制映射）：对象目标的
            // `class <cls>`——换对象所属类；类 guts 的生灭随
            // wasClass/willBeClass 迁移（类→非类 = 删 guts + 级联毁灭
            // 子类与实例，析构器照跑；非类→类 = 空 guts、superclasses
            // = [::oo::object]，TclOOAllocClass 同形）。
            let cname = def_target_name(&target);
            // 根类锁（ROOT_OBJECT/ROOT_CLASS 先于元数）。
            if cname == "::oo::object" {
                crate::interp::commands::list::set_error_code(interp, ec::TCL_OO_MONKEY_BUSINESS);
                return Err(Error::Msg(
                    "may not modify the class of the root object class".to_string(),
                ));
            }
            if cname == "::oo::class" {
                crate::interp::commands::list::set_error_code(interp, ec::TCL_OO_MONKEY_BUSINESS);
                return Err(Error::Msg(
                    "may not modify the class of the class of classes".to_string(),
                ));
            }
            if rest.len() != 1 {
                return Err(Error::wrong_args_with_usage(
                    &cmd_name,
                    2,
                    rest.len() + 1,
                    "className",
                ));
            }
            // 新类在**调用方**语境解析（GetClassInOuterContext）。
            let caller = interp
                .oo
                .define_caller_ns
                .map(|id| interp.oo.name_of(id).to_string())
                .unwrap_or_else(|| "::".to_string());
            let typed_cls = rest[0].as_str();
            // GetClassInOuterContext：调用方语境解析（相对调用方 ns，
            // 再落全局回退——方法内 `oo::objdefine obj class Sub` 的
            // Sub 按命令解析找到 ::Sub）。
            let Some(new_id) = resolve_object_key_id_in(interp, &caller, typed_cls) else {
                return Err(does_not_refer!(interp, true, typed_cls));
            };
            let new_cls = interp.oo.name_of(new_id).to_string();
            if !interp.oo.is_class(&new_cls) {
                crate::interp::commands::list::set_error_code(
                    interp,
                    &ec::lookup_class(&typed_cls),
                );
                return Err(Error::Msg(
                    "the class of an object must be a class".to_string(),
                ));
            }
            if cname == new_cls {
                crate::interp::commands::list::set_error_code(interp, ec::TCL_OO_MONKEY_BUSINESS);
                return Err(Error::Msg(
                    "may not change classes into an instance of themselves".to_string(),
                ));
            }
            let old_cls = interp.oo.obj_get(&cname).map(|o| o.class);
            let was_class = interp.oo.obj_get(&cname).is_some_and(|o| o.is_class());
            let will_be_class = class_hierarchy_contains(interp, &new_cls, "::oo::class");
            if let Some(old_id) = old_cls {
                if interp.oo.name_of(old_id) != new_cls {
                    if was_class && !will_be_class {
                        // 类→非类：TclOODeleteDescendants（mixinSubs/
                        // subclasses/instances 自尾出栈毁灭，析构器照跑）
                        // 后 TclOOReleaseClassContents。
                        let cid = interp.oo.intern_name(&cname);
                        let mut doomed: Vec<String> = Vec::new();
                        for &kid in interp.oo.creation_order.iter().rev() {
                            let kn = interp.oo.name_of(kid).to_string();
                            if kn == cname {
                                continue;
                            }
                            let Some(o) = interp.oo.obj_get(&kn) else {
                                continue;
                            };
                            let is_sub = o.as_class().is_some_and(|c| {
                                c.superclasses
                                    .iter()
                                    .any(|s| interp.oo.lookup_name(s) == Some(cid))
                            });
                            let is_inst = o.class == cid && !o.is_class();
                            if is_sub || is_inst {
                                doomed.push(kn);
                            }
                        }
                        for k in doomed {
                            destroy_object_implicit(interp, &k, false)?;
                        }
                        if let Some(o) = interp.oo.obj_get_mut(&cname) {
                            o.class_part = None;
                        }
                    } else if !was_class && will_be_class {
                        // 非类→类：TclOOAllocClass（superclasses =
                        // [::oo::object]）。
                        if let Some(o) = interp.oo.obj_get_mut(&cname) {
                            o.class_part = Some(Box::new(ClassPart {
                                superclasses: vec!["::oo::object".to_string()],
                                ..Default::default()
                            }));
                        }
                    }
                    let new_id = interp.oo.intern_name(&new_cls);
                    if let Some(o) = interp.oo.obj_get_mut(&cname) {
                        o.class = new_id;
                    }
                    bump_mutation_stamp(interp);
                }
            }
            Ok(Value::empty())
        }
        "definitionnamespace" => {
            // TIP524（define.n METHOD: definitionnamespace）：class_only、
            // 根类锁检查与 1..=2 元数均已由入口 DefWordSpec 先序完成。
            let kind = if rest.len() == 2 {
                const KINDS: &[&str] = &["-class", "-instance"];
                match resolve_sub(rest[0].as_str(), KINDS) {
                    Some(k) => k,
                    None => {
                        crate::interp::commands::list::set_error_code(
                            interp,
                            &ec::lookup_index_kind(&rest[0].as_str()),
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
                    .map(|id| interp.oo.name_of(id).to_string())
                    .unwrap_or_default();
                let canon = if ns_arg.starts_with("::") {
                    ns_arg.clone()
                } else {
                    crate::interp::commands::namespace::qualify(&caller, &ns_arg)
                };
                if !interp.ns_exists(&canon) {
                    crate::interp::commands::list::set_error_code(
                        interp,
                        &ec::lookup_namespace(&ns_arg),
                    );
                    // tclsh 口径：绝对名 = 裸 not found；相对名带
                    // `in "<caller>"` 后缀（oo-43.11）。
                    return Err(Error::Msg(if ns_arg.starts_with("::") {
                        format!("namespace \"{}\" not found", ns_arg)
                    } else {
                        format!("namespace \"{}\" not found in \"{}\"", ns_arg, caller)
                    }));
                }
                Some(canon)
            };
            if let DefineTarget::Class(cname) = &target {
                if let Some(c) = interp.oo.class_of_mut(cname) {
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
                return Ok(Value::from_str(if interp.oo.define_private {
                    "1"
                } else {
                    "0"
                }));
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
                let r = run_define_script(interp, t, &rest[0], tag, 1, 2, None);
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
                // 非定义词 = 私有语境里的普通命令（`private ::error msg`
                // 执行并传播错误——oo-37.1/37.3）。
                let r = if def_word_spec(rest[0].as_str()).is_some() {
                    def_dispatch(interp, rest[0].as_str(), &rest[1..])
                } else {
                    interp.dispatch_values(rest)
                };
                interp.oo.define_cmd_prefix = prev_prefix;
                r
            };
            interp.oo.define_private = saved;
            r
        }
        "classmethod" => {
            // TIP500（Tcl 9.1）：定义类方法在所属类的真实 delegate 类实体上
            // （子类通过 delegate 继承链自动继承）；`private classmethod` 强制不导出。
            let cname = def_target_name(&target);
            let del_key = interp
                .oo
                .class_of(&cname)
                .and_then(|c| c.delegate)
                .map(|id| interp.oo.name_of(id).to_string());
            if rest.len() == 1 {
                // 单参形：若 delegate 已有同名方法则在非 private 语境下确保导出。
                if let Some(dk) = del_key {
                    if !interp.oo.define_private {
                        let dtarget = DefineTarget::Class(dk);
                        if take_method_place(interp, &dtarget, rest[0].as_str()) {
                            set_export(interp, &dtarget, rest[0].as_str(), true);
                        }
                    }
                }
                return Ok(Value::empty());
            }
            let name = rest[0].as_str().to_string();
            let exported = !interp.oo.define_private && name_exports(&name);
            let params = parse_param_list(interp, rest[1].as_str())?;
            let def = MethodDef {
                params: params.into(),
                body: interp.oo.intern_name(rest[2].as_str()),
                exported,
                private: interp.oo.define_private,
                kind: MethodKind::Tcl,
                proc_memo: fresh_memo(),
                head_cache: RefCell::new(None),
                src: None,
            };
            let dest = match &del_key {
                Some(dk) => DefineTarget::Class(dk.clone()),
                None => DefineTarget::Object(cname.clone()),
            };
            set_method(interp, &dest, &name, def)?;
            // TclOODefineClassMethodObjCmd (tclOODefineCmds.c:2372): also
            // install a forward method on the class itself so instances
            // route `method ...` through `<objns>::myclass method ...`,
            // reaching the delegate's real implementation with self = class.
            let fwd = MethodDef {
                params: Vec::new().into(),
                body: interp.oo.intern_name(""),
                exported,
                private: interp.oo.define_private,
                kind: MethodKind::Forward {
                    cmd: "myclass".to_string(),
                    prefix: vec![name.clone()],
                },
                proc_memo: fresh_memo(),
                head_cache: RefCell::new(None),
                src: None,
            };
            set_method(interp, &DefineTarget::Class(cname), &name, fwd)
        }
        "initialise" | "initialize" => {
            // TIP500（Tcl 9.1）：在类对象命名空间内以空参 lambda 求值初始化体。
            let cname = def_target_name(&target);
            let class_ns_id = object_ns_id_of(interp, &cname);
            with_oo_name(interp, class_ns_id, |interp, class_ns| {
                interp.ensure_ns_materialized(class_ns);
                let lambda =
                    Value::from_list(&[Value::empty(), rest[0].clone(), Value::from_str(class_ns)]);
                interp.dispatch_values(&[Value::from_str("apply"), lambda])
            })
        }
        "property" => def_property(interp, &target, rest),
        _ => Err(Error::invalid_command(word)),
    }
}

/// Tcl_GetIndexFromObj 的菜单匹配（exact 优先、唯一前缀次之）：命中
/// 返回表项；未命中 = `bad {msg} "{typed}": must be {menu}` +
/// {TCL LOOKUP INDEX {msg} typed}（菜单 Oxford 逗号序——tclIndexObj.c
/// 的 error 面）。
pub(super) fn index_from_obj(
    interp: &mut Interp,
    typed: &str,
    table: &[&str],
    msg: &str,
) -> Result<usize> {
    if let Some(pos) = table.iter().position(|t| *t == typed) {
        return Ok(pos);
    }
    let hits: Vec<usize> = table
        .iter()
        .enumerate()
        .filter(|(_, t)| t.starts_with(typed))
        .map(|(i, _)| i)
        .collect();
    if hits.len() == 1 {
        return Ok(hits[0]);
    }
    let menu = render_or_list_oxford(&table.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    let err = if hits.len() > 1 {
        format!("ambiguous {} \"{}\": must be {}", msg, typed, menu)
    } else if table.is_empty() {
        format!("bad {} \"{}\": no valid options", msg, typed)
    } else {
        format!("bad {} \"{}\": must be {}", msg, typed, menu)
    };
    crate::interp::commands::list::set_error_code(interp, &ec::lookup_index(msg, typed));
    Err(Error::Msg(err))
}

/// InstallStdPropertyImpls 的名字校验（TclScanElement 简单词面 +
/// 连字符/命名空间/括号四律，声明序）：违例 = `bad property name
/// "{name}": {reason}` + {TCL OO PROPERTY_FORMAT}。
fn validate_prop_name(name: &str) -> Result<()> {
    let reason = if name.starts_with('-') {
        Some("must not begin with -")
    } else if !is_simple_list_word(name) {
        Some("must be a simple word")
    } else if name.contains("::") {
        Some("must not contain namespace separators")
    } else if name.contains('(') || name.contains(')') {
        Some("must not contain parentheses")
    } else {
        None
    };
    match reason {
        Some(r) => Err(Error::Msg(format!("bad property name \"{}\": {}", name, r))),
        None => Ok(()),
    }
}

/// TclScanElement 的简单词面（TCL_DONT_QUOTE_HASH 旗）：列表元素无需
/// 引字即可往返 = 非空且不含空白/`;`/`"`/`{`/`}`/`\`/`[`。前导 `#`
/// 免引（DONT_QUOTE_HASH——oracle `property #x` 合法）。
fn is_simple_list_word(s: &str) -> bool {
    !s.is_empty()
        && !s.bytes().any(|b| {
            matches!(
                b,
                b' ' | b'\t' | b'\n' | b'\r' | b';' | b'"' | b'{' | b'}' | b'\\' | b'['
            )
        })
}

/// 9.1 `property` definition word（tclOOProp.c TclOODefinePropertyCmd
/// 对应物，oo::configurable 类/实例方言）：逐名解析 `-get`/`-set`/
/// `-kind` 尾随选项（GetIndexFromObj 缩写面 + 缺值 `missing … to go
/// with … option`/TCL WRONGARGS 面）→ 名字校验（InstallStdPropertyImpls）
/// → 标准访问器装配（可读且无用户 getter / 可写且无用户 setter 时装
/// PropAccessor `<ReadProp-{strip}>`/`<WriteProp-{strip}>`）→ 连字符名
/// 注册（TclOORegisterProperty 的 per-list 增删）→ 用户脚本 proc 方法
/// 装配（getter 参 = 空、setter 参 = value）。
pub(super) fn def_property(
    interp: &mut Interp,
    target: &DefineTarget,
    rest: &[Value],
) -> Result<Value> {
    let configurable = match target {
        DefineTarget::Class(c) => interp.oo.class_of(c).is_some_and(|x| x.configurable),
        DefineTarget::Object(o) => interp.oo.obj_get(o.as_str()).is_some_and(|obj| {
            interp
                .oo
                .class_of(interp.oo.name_of(obj.class))
                .is_some_and(|c| c.configurable)
                || obj.as_class().is_some_and(|c| c.configurable)
        }),
    };
    if !configurable {
        return Err(Error::invalid_command("property"));
    }
    const OPTIONS: [&str; 3] = ["-get", "-kind", "-set"];
    const KINDS: [&str; 3] = ["readable", "readwrite", "writable"];
    let mut i = 0;
    while i < rest.len() {
        let prop_obj = rest[i].as_str().to_string();
        i += 1;
        // KIND_RW 缺省（C 的 int kind = KIND_RW）。
        let mut kind_idx = 1usize;
        let mut getter_script: Option<String> = None;
        let mut setter_script: Option<String> = None;
        while i < rest.len() && rest[i].as_str().starts_with('-') {
            let opt = rest[i].as_str().to_string();
            let oi = match index_from_obj(interp, &opt, &OPTIONS, "option") {
                Ok(oi) => oi,
                Err(e) => return Err(e),
            };
            if i + 1 >= rest.len() {
                // `missing {body|kind value} to go with {opt} option` +
                // {TCL WRONGARGS}（Tcl_SetErrorCode 面，ooProp-4.2-4.4）。
                crate::interp::commands::list::set_error_code(
                    interp,
                    crate::interp::error_code::TCL_WRONGARGS,
                );
                let what = if oi == 1 { "kind value" } else { "body" };
                return Err(Error::Msg(format!(
                    "missing {} to go with {} option",
                    what, OPTIONS[oi]
                )));
            }
            let arg = rest[i + 1].as_str().to_string();
            i += 2;
            match oi {
                0 => getter_script = Some(arg),
                1 => {
                    kind_idx = match index_from_obj(interp, &arg, &KINDS, "kind") {
                        Ok(k) => k,
                        Err(e) => return Err(e),
                    };
                }
                _ => setter_script = Some(arg),
            }
        }
        // KINDS 序 = readable/readwrite/writable（KIND_RO/KIND_RW/KIND_WO
        // ——kind=readable = 只读、kind=writable = 只写）。
        let kind_ro = kind_idx == 0;
        let kind_wo = kind_idx == 2;
        // InstallStdPropertyImpls：校验 + 标准访问器装配（registerReader
        // = kind != KIND_WO、registerWriter = kind != KIND_RO）；违例
        // errorCode = {TCL OO PROPERTY_FORMAT}（ooProp-4.1）。
        if let Err(e) = validate_prop_name(&prop_obj) {
            crate::interp::commands::list::set_error_code(
                interp,
                crate::interp::error_code::TCL_OO_PROPERTY_FORMAT,
            );
            return Err(e);
        }
        let stripped = prop_obj.trim_start_matches('-');
        let want_std_getter = !kind_wo && getter_script.is_none();
        let want_std_setter = !kind_ro && setter_script.is_none();
        let install_std =
            |interp: &mut Interp, target: &DefineTarget, name: &str, which: (&str, bool)| {
                if !which.1 {
                    return;
                }
                let def = MethodDef {
                    private: false,
                    params: Vec::new().into(),
                    body: interp.oo.empty_id,
                    exported: false,
                    kind: MethodKind::PropAccessor {
                        var: name.to_string(),
                        is_getter: which.0 == "get",
                    },
                    proc_memo: fresh_memo(),
                    head_cache: std::cell::RefCell::new(None),
                    src: None,
                };
                let mname = format!(
                    "<{}Prop-{}>",
                    if which.0 == "get" { "Read" } else { "Write" },
                    name
                );
                let _ = set_method(interp, target, &mname, def);
            };
        install_std(interp, target, stripped, ("get", want_std_getter));
        install_std(interp, target, stripped, ("set", want_std_setter));
        // TclOORegisterProperty/RegisterInstanceProperty：连字符名按旗标
        // 增删（per-list add-or-remove）。
        let hyphenated = format!("-{}", prop_obj.trim_start_matches('-'));
        match target {
            DefineTarget::Class(c) => {
                if let Some(cl) = interp.oo.class_of_mut(c) {
                    cl.properties.register(&hyphenated, !kind_wo, !kind_ro);
                }
            }
            DefineTarget::Object(o) => {
                if let Some(ob) = interp.oo.obj_get_mut(o.as_str()) {
                    ob.extra_mut()
                        .properties
                        .register(&hyphenated, !kind_wo, !kind_ro);
                }
            }
        }
        // 用户脚本 proc 方法（getter 参 = 空、setter 参 = value；unexported）。
        let install_script =
            |interp: &mut Interp, target: &DefineTarget, mname: &str, params: &str, body: &str| {
                let mut md = plain_method(interp);
                md.exported = false;
                md.params = parse_param_list(interp, params)?.into();
                md.body = interp.oo.intern_name(body);
                set_method(interp, target, mname, md)
            };
        if let Some(body) = getter_script {
            install_script(
                interp,
                target,
                &format!("<ReadProp-{}>", stripped),
                "",
                &body,
            )?;
        }
        if let Some(body) = setter_script {
            install_script(
                interp,
                target,
                &format!("<WriteProp-{}>", stripped),
                "value",
                &body,
            )?;
        }
    }
    bump_mutation_stamp(interp);
    Ok(Value::empty())
}

pub(super) fn def_target_name(target: &DefineTarget) -> String {
    match target {
        DefineTarget::Class(c) | DefineTarget::Object(c) => c.clone(),
    }
}

/// Insert or replace a method in the target's own table (redefinition
/// resets the export state to the name-derived default).
pub(super) fn set_method(
    interp: &mut Interp,
    target: &DefineTarget,
    name: &str,
    def: MethodDef,
) -> Result<Value> {
    let exported = def.exported;
    match target {
        DefineTarget::Class(cn) => {
            if let Some(c) = interp.oo.class_of_mut(cn) {
                if let Some(slot) = c.methods.iter_mut().find(|(n, _)| n == name) {
                    slot.1 = def;
                } else {
                    c.methods.push((name.to_string(), def));
                }
                if exported {
                    // A fresh exporting definition overrides an earlier
                    // `unexport name` (oo-4.6).
                    c.hidden.retain(|h| h != name);
                    c.mentioned.retain(|m| m != name);
                }
            }
        }
        DefineTarget::Object(on) => {
            if let Some(o) = interp.oo.obj_get_mut(on.as_str()) {
                let ex = o.extra_mut();
                let methods = &mut ex.methods;
                if let Some(slot) = methods.iter_mut().find(|(n, _)| n == name) {
                    slot.1 = def;
                } else {
                    methods.push((name.to_string(), def));
                }
                if exported {
                    ex.hidden.retain(|h| h != name);
                    ex.mentioned.retain(|m| m != name);
                }
            }
        }
    }
    bump_mutation_stamp(interp);
    Ok(Value::empty())
}

pub(super) fn find_table_mut<'a>(
    interp: &'a mut Interp,
    target: &DefineTarget,
) -> Option<&'a mut Vec<(String, MethodDef)>> {
    match target {
        DefineTarget::Class(cn) => interp.oo.class_of_mut(cn).map(|c| &mut c.methods),
        DefineTarget::Object(on) => interp
            .oo
            .obj_get_mut(on.as_str())
            .map(|o| &mut o.extra_mut().methods),
    }
}

pub(super) fn set_export(
    interp: &mut Interp,
    target: &DefineTarget,
    name: &str,
    exported: bool,
) -> bool {
    bump_mutation_stamp(interp);
    // D-41⑤：对象目标的 unexport 隐藏（继承方法也藏——hidden 名单），
    // export 解除。类目标的同名方法仍走 exported 位。
    if let DefineTarget::Object(oname) = target {
        if let Some(o) = interp.oo.obj_get_mut(oname.as_str()) {
            let ex = o.extra_mut();
            // 对象自有方法：exported 位是权威（method Foo 定义的私有
            // 方法经 export Foo 转正——oo-4.1）。
            if let Some(slot) = ex.methods.iter_mut().find(|(n, _)| n == name) {
                slot.1.exported = exported;
                // TIP500：显式 export/unexport 都是可见性重定——同时
                // 脱离 private 面（oo-40.2/40.3）。
                slot.1.private = false;
                if exported {
                    ex.hidden.retain(|h| h != name);
                }
                return true;
            }
            // 非自有名：tclOO 空记录旗标面（oo-20 机制映射）——export
            // 装空记录只持 PUBLIC 旗标（强制可见名单），unexport 装
            // 空 hidden 记录（hidden 名单）。
            if exported {
                ex.hidden.retain(|h| h != name);
                if !ex.exported_extra.iter().any(|x| x == name) {
                    ex.exported_extra.push(name.to_string());
                }
            } else {
                ex.exported_extra.retain(|x| x != name);
                if !ex.hidden.iter().any(|h| h == name) {
                    ex.hidden.push(name.to_string());
                }
            }
            return true;
        }
        return false;
    }
    if let Some(cn) = match target {
        DefineTarget::Class(c) => Some(c.clone()),
        _ => None,
    } {
        // 类自有方法走 exported 位；非自有名（核心私有方法/继承名）
        // 走类级空记录旗标名单。
        let has_own = interp
            .oo
            .class_of(&cn)
            .is_some_and(|c| c.methods.iter().any(|(n, _)| n == name));
        if has_own {
            if let Some(table) = find_table_mut(interp, target) {
                if let Some(slot) = table.iter_mut().find(|(n, _)| n == name) {
                    slot.1.exported = exported;
                    slot.1.private = false;
                    return true;
                }
            }
        }
        if let Some(c) = interp.oo.class_of_mut(&cn) {
            if exported {
                if !c.exported_extra.iter().any(|x| x == name) {
                    c.exported_extra.push(name.to_string());
                }
                return true;
            }
            // 非自有名的 unexport：清旗标后回 false——unexport 词臂的
            // 既有回落（cls.hidden push）继续持有隐藏面。
            c.exported_extra.retain(|x| x != name);
            return false;
        }
    }
    false
}

pub(super) fn take_method(
    interp: &mut Interp,
    target: &DefineTarget,
    name: &str,
) -> Option<MethodDef> {
    bump_mutation_stamp(interp);
    if let Some(table) = find_table_mut(interp, target) {
        if let Some(pos) = table.iter().position(|(n, _)| n == name) {
            return Some(table.remove(pos).1);
        }
    }
    None
}

pub(super) fn delete_method(interp: &mut Interp, target: &DefineTarget, name: &str) {
    bump_mutation_stamp(interp);
    if let Some(table) = find_table_mut(interp, target) {
        if let Some(pos) = table.iter().position(|(n, _)| n == name) {
            table.remove(pos);
        }
    }
}
