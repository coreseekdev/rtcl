//! TclOO method execution, `ProcDef`/prelink memoisation, object & `my`
//! dispatchers, `self`/`next`/`nextto`/`classvariable`, and `configure`.

use super::*;
use crate::interp::error_code as ec;

// ── method execution ───────────────────────────────────────────────────

/// `my <method> ?args?` 转调（槽机制/slot op 算法的 Get/Set/Resolve 面
/// ——tclOODefineCmds.c CallSlotGet/CallSlotSet/CallSlotResolve 的
/// TclOOPrivateObjectCmd 同构：私有视图（flags=0）转调）。
pub(super) fn slot_my_call(
    interp: &mut Interp,
    key: &str,
    method: &str,
    args: &[Value],
) -> Result<Value> {
    let typed_val = Value::from_str(key);
    let mv = Value::from_str(method);
    invoke_method(interp, key, method, &mv, args, "my", &typed_val, true, None)
}

/// `--default-operation` 转调（Slot_Unknown 的缺省操作臂）。
fn slot_default_op(interp: &mut Interp, key: &str, args: &[Value]) -> Result<Value> {
    slot_my_call(interp, key, "--default-operation", args)
}

/// 槽操作的 wrong-args（`Tcl_WrongNumArgs(interp, skip, objv, ...)` 形：
/// usage 词 = `<typed> <method>` 或带参说明）。
fn slot_wrong_args(typed: &str, method: &str, usage: &str, got: usize, min: usize) -> Error {
    Error::wrong_args_with_usage(&format!("{typed} {method}"), min, got, usage)
}

/// Execute chain entry `index` for object `key` (`typed` = as-typed object
/// name, used in messages and `info level 0`).  `private_view`/`ctx` =
/// 调用视图（TclOOInvokeContext 的 callPtr->flags 面）：公用对象命令
/// (PUBLIC) vs `my`/未知回退（flags=0）；`next` 经 ActiveMethod贯穿。
#[allow(clippy::too_many_arguments)]
pub(super) fn exec_chain_entry(
    interp: &mut Interp,
    key_id: u32,
    method_id: u32,
    index: usize,
    // perf-lint:expect(PERF009, reason = "conditionally clones chain Rc into ActiveMethod")
    chain: &Rc<[ChainEntry]>,
    call_args: &[Value],
    typed: &str,
    typed_val: &Value,
    fresh_chain: bool,
    private_view: bool,
    ctx: Option<Owner>,
    // core unknown wrong-args 的 usage 头词数（Tcl_WrongNumArgs 的
    // objv[0..skip] 面）：1 = 仅调用头词（`$o` 无方法词 / `next` 贯穿
    // ——oracle `should be "o method ?arg ...?"` / `"next method
    // ?arg ...?"`），2 = 头词 + 方法词（直调 `my unknown` ——
    // `should be "my unknown method ?arg ...?"`）。
    unknown_hdr: usize,
    // 本链 = 未命中回退 unknown 链（OO_UNKNOWN_METHOD 链旗标——`self
    // call` 渲染全条目 kind=unknown；仅 unknown 回退两点传 true）。
    unknown_chain: bool,
) -> Result<Value> {
    with_oo_name(interp, key_id, |interp, key| {
        with_oo_name(interp, method_id, |interp, method| {
            let entry = &chain[index];
            match entry.def.kind.clone() {
                MethodKind::Builtin(name) => match name {
                    "destroy" => {
                        if !call_args.is_empty() {
                            return Err(Error::wrong_args_with_usage(
                                typed,
                                2,
                                2 + call_args.len(),
                                crate::interp::usage::U_DESTROY,
                            ));
                        }
                        destroy_object(interp, key, false)
                    }
                    "create" => oo_create(interp, key, call_args, typed),
                    "createWithNamespace" => oo_create_with_ns(interp, key, call_args, typed),
                    "new" => oo_new(interp, key, call_args, typed),
                    "configure" => cmd_configure(interp, key, call_args, typed),
                    // D-43⑤：my variable / my varname / my eval——对象 ns 语义
                    // （variable 链接对象 ns 变量进当前帧；varname 出全名；eval
                    // 在对象 ns 求值）。<cloned> 为复制钩子占位（oo::copy 另走
                    // build_chain 探测）。
                    "variable" => {
                        let ns_str = object_ns_of(interp, key).to_string();
                        oo_variable_method(interp, &ns_str, call_args)
                    }
                    "varname" => {
                        // Tcl_GetVariableFullName 面：对象命名空间里的变量若是
                        // `namespace upvar`/`upvar` 别名，报**目标**全名
                        // （oo-19.4/19.5：`namespace upvar :: tcl_platform(platform)
                        // foo` → ::tcl_platform(platform)）。
                        let ns = object_ns_of(interp, key).to_string();
                        let name = call_args.first().map(|v| v.as_str()).unwrap_or("");
                        if let Some(suffix) = active_private_suffix(interp, name) {
                            let keyp = format!("{}::{}", ns, suffix);
                            if !interp
                                .var_arena
                                .root()
                                .contains(&keyp.trim_start_matches(':'))
                            {
                                interp.global_note_phantom(&keyp);
                            }
                            return Ok(Value::from_str(&keyp));
                        }
                        let (base, elem) = crate::interp::util::split_array_ref(name)
                            .map(|(b, i)| (b, Some(i)))
                            .unwrap_or((name, None));
                        let key0 = format!("{}::{}", ns.trim_start_matches(':'), base);
                        let full = match interp.link_follow(&key0) {
                            Some(t) => match elem {
                                Some(i) => format!("::{}({})", t, i),
                                None => format!("::{}", t),
                            },
                            None => {
                                // TclOOLookupObjectVar 的副作用：变量在对象表
                                // 落一个无值 Var（"ghost"），`namespace which
                                // -variable` 随即可见而 `info exists` 仍为 0
                                //（oo-19.4，Bug 74b6110204）。
                                if !interp.var_arena.root().contains(&key0) {
                                    interp.global_note_phantom(&key0);
                                }
                                format!("{}::{}", ns, name)
                            }
                        };
                        Ok(Value::from_str(&full))
                    }
                    "eval" => {
                        // perf-lint:expect(PERF001, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
                        let ns_str = object_ns_of(interp, key).to_string();
                        interp.ensure_ns_materialized(&ns_str);
                        let script = call_args
                            .iter()
                            .map(|v| v.as_str())
                            .collect::<Vec<_>>()
                            .join(" ");
                        // TclOO_Object_Eval：TclPushStackFrame 绑定对象命名空间的
                        // varTable——体是独立的 info level 帧（level0 = 调用词）、
                        // 未限定变量落 ns 表、`upvar 0` 别名随 ns 存活（oo-3.5a）。
                        let mut words = vec![Value::from_str(typed), Value::from_str(method)];
                        words.extend(call_args.iter().cloned());
                        let level0_text = Value::from_list(&words).as_str().to_string();
                        let call_text = level0_text.clone();
                        let body_cl = if call_args.len() == 1 {
                            call_args[0].cl_locs()
                        } else {
                            None
                        };
                        // TclOO_Object_Eval 的帧 clientData = 方法语境：eval 体内
                        // `self`/`my` 仍以本对象为当前对象（oo-18.12）。
                        let eval_obj = interp.oo.intern_name(key);
                        let eval_method = interp.oo.intern_name("eval");
                        let eval_chain = Rc::clone(&interp.oo.caches.empty_chain);
                        let eval_depth = interp.frames.len();
                        interp.oo.active.push(ActiveMethod {
                            obj: eval_obj,
                            method: eval_method,
                            chain: eval_chain,
                            index: 0,
                            frame_depth: eval_depth,
                            virtual_frame: true,
                            chain_invalid: false,
                            private_view: false,
                            ctx: None,
                            unknown_chain: false,
                        });
                        let r = crate::interp::commands::namespace::eval_namespace_body(
                            interp,
                            &ns_str,
                            &script,
                            body_cl,
                            (crate::interp::tip280::CmdFrameKind::Eval, None, 1),
                            level0_text,
                            call_text,
                        );
                        interp.oo.active.pop();
                        if let Err(e) = &r {
                            if interp.err_is_error(e) {
                                // TclOO_Object_Eval 出口帧：`(in "my eval" script
                                // line N)` / `(in "::obj eval" script line N)`
                                // （oo-18.4/18.5）。
                                // 调用词形决定帧名：`my eval` 保留 as-typed 头，
                                // 对象命令形用对象规范名（oo-18.4/18.5）。
                                // 调用视图：`my`（私有）保留 as-typed 头，对象
                                // 命令形用对象规范名（oo-18.4/18.5）。
                                let head = if private_view {
                                    "my eval".to_string()
                                } else {
                                    format!("{} eval", key)
                                };
                                let tag = format!("in \"{}\" script", head);
                                let pending_rel = interp.error_state.pending_top_rel_line();
                                match pending_rel {
                                    Some(n) => interp.err_exit_frame_at(&tag, n),
                                    None => interp.err_exit_frame(&tag),
                                }
                            }
                        }
                        r
                    }
                    // oo-17 机制映射：`unknown` 核心方法（tclOOBasic.c
                    // TclOO_Object_Unknown）= unknown-method 错误生成器。消息名
                    // = objv[skip]（invoke_method 的 FORCE_UNKNOWN 回退把原方法
                    // 名放 call_args[0]；直调 `my unknown zap` 的 objv[skip] 亦
                    // = call_args[0]）；must-be 清单视图 = 调用 flags & PUBLIC
                    // （private_view）。无方法名实参 → wrong # args（usage 头
                    // 词数按 unknown_hdr——oracle 钉形）。
                    "unknown" => {
                        if call_args.is_empty() {
                            let header = if unknown_hdr > 1 {
                                format!("{typed} {method}")
                            } else {
                                typed.to_string()
                            };
                            return Err(Error::wrong_args_with_usage(
                                &header,
                                2,
                                1,
                                "method ?arg ...?",
                            ));
                        }
                        let name_arg = call_args[0].as_str().to_string();
                        Err(unknown_method_error(
                            interp,
                            key,
                            typed,
                            &name_arg,
                            private_view,
                            ctx,
                        ))
                    }
                    "<cloned>" => Ok(Value::empty()),
                    // 2a（tclOOBasic.c:2048-2074）：::oo::SingletonInstance 的 destroy /
                    // <cloned> 内建方法——阻止单例销毁与克隆（TCL OO SINGLETON）。
                    "singleton_destroy" => {
                        crate::interp::commands::list::set_error_code(interp, ec::TCL_OO_SINGLETON);
                        Err(Error::Msg("may not destroy a singleton object".to_string()))
                    }
                    "singleton_cloned" => {
                        crate::interp::commands::list::set_error_code(interp, ec::TCL_OO_SINGLETON);
                        Err(Error::Msg("may not clone a singleton object".to_string()))
                    }
                    // D4（oo-1.18.4/5）：oo::class 内建构造器（tclOOBasic.c
                    // classConstructor / TclOO_Class_Constructor）——ctor_chain 在
                    // linearize 的 ::oo::class 链位插入的条目；语境对象 = 元类
                    // 实例（`B create C` 的 C），`next` 穿透或链尾自跑。
                    "class_ctor" => oo_class_builtin_ctor(interp, key, call_args, typed),
                    _ => Ok(Value::empty()),
                },
                MethodKind::Forward { cmd, prefix } => {
                    // tclOOMethod.c InvokeForwardMethod（oo-6.x 机制映射）：
                    //
                    // 1. 解析 scope：`lookupNsPtr = oPtr->namespacePtr`——目标
                    //    命令在**被调对象的命名空间**按普通 ns 解析律解析
                    //    （相对名先试 <objns>::name 再回全局 ::name；绝对名
                    //    直达）。解析发生在**调用时**（Bug 3610404：对象 ns 内
                    //    的 rename/traces 即时生效），且只影响命令词解析——
                    //    目标命令随后看到的变量/命名空间语境仍是调用方的
                    //    （oo-6.1：forward lappend 写的是调用方帧的 result）。
                    //    rtcl 载体 = `Interp::cmd_lookup_ns`（tailcall 同款的
                    //    lookup-only 覆盖，dispatch_values_body 在命令取得后
                    //    归还 caller 语境）。
                    //
                    // 2. wrong-args 改写：tclEnsemble.c TclInitRewriteEnsemble
                    //    的累计律（tclIndexObj.c Tcl_WrongNumArgs 的 rewrite
                    //    面，Bug 3400658）——根 rewrite：source = 方法调用词
                    //    [typed, method]、removed = skip = 2、inserted =
                    //    prefix 词数（cmdName + 前缀注入词）；嵌套（多步
                    //    forward）在已开的 rewrite 上累计：inserted < 2 时
                    //    removed 补差、inserted 换新，否则 inserted 加差。
                    //    消费方 = proc_arity_error（proc/方法 arity 面）与
                    //    作用域出口的 render_ens_wrong_args（内建目标面）。
                    let ns_str = object_ns_of(interp, key).to_string();
                    let ns_id = interp.syms.borrow_mut().intern(&ns_str);
                    interp.cmd_lookup_ns = Some(ns_id);
                    let to_insert = prefix.len() + 1; // prefixObj = [cmdName] + prefix
                    let saved = interp.ens_rewrite.take();
                    interp.ens_rewrite = match &saved {
                        None => Some(crate::error::EnsRewrite {
                            source: vec![typed.to_string(), method.to_string()],
                            removed: 2,
                            inserted: to_insert,
                            arg_positions: Vec::new(),
                        }),
                        Some(rw) => {
                            let mut n = rw.clone();
                            if n.inserted < 2 {
                                n.removed += 2 - n.inserted;
                                n.inserted = to_insert;
                            } else {
                                n.inserted += to_insert - 2;
                            }
                            Some(n)
                        }
                    };
                    let mut args: Vec<Value> = vec![Value::from_str(&cmd)];
                    for p in &prefix {
                        args.push(Value::from_str(p));
                    }
                    args.extend_from_slice(call_args);
                    let r = interp.dispatch_values(&args).map_err(|e| {
                        crate::interp::commands::namespace::render_ens_wrong_args(interp, e)
                    });
                    interp.ens_rewrite = saved;
                    r
                }
                MethodKind::Slot(op) => {
                    // oo-32/33/34 机制映射：槽操作 = methodtype 级方法
                    //（tclOODefineCmds.c Slot_Append/Slot_Set/Slot_Clear/…），
                    // 内容面全在 `my Get`/`my Set`/`my Resolve` 转调——子类覆盖
                    // （oo-32 sampleSlot）经正常分派拦截。
                    match op {
                        // Slot_Clear：零参强制（`wrong # args: should be
                        // "<typed> -clear"`），Set(空)（ClassSuper_Set 空 = 重置
                        // ::oo::object——oo-33 钉形）。
                        "-clear" => {
                            if !call_args.is_empty() {
                                return Err(slot_wrong_args(
                                    typed,
                                    method,
                                    "",
                                    call_args.len() + 1,
                                    1,
                                ));
                            }
                            slot_my_call(interp, key, "Set", &[Value::empty()])
                        }
                        "-append" | "-prepend" | "-appendifnew" | "-set" | "-remove" => {
                            if call_args.is_empty() && op != "-set" {
                                // skip == objc：零值短路（Slot_Append/Prepend/
                                // Remove/AppendNew）。Slot_Set 零参**不**短路
                                // ——Set(空列表)（mixin/superclass 槽的 bare 形
                                // = 重置/清空，oo-33 sc-bare 钉形）。
                                return Ok(Value::empty());
                            }
                            let mut resolved: Vec<Value> = Vec::with_capacity(call_args.len());
                            for item in call_args {
                                let one = [item.clone()];
                                resolved.push(slot_my_call(interp, key, "Resolve", &one)?);
                            }
                            match op {
                                "-set" => {
                                    let list = Value::from_list(&resolved);
                                    slot_my_call(interp, key, "Set", &[list])
                                }
                                _ => {
                                    let cur = slot_my_call(interp, key, "Get", &[])?;
                                    let old: Vec<Value> =
                                        cur.as_list().unwrap_or_else(|| Vec::new());
                                    let next_list: Vec<Value> = match op {
                                        "-append" => {
                                            let mut next = old;
                                            next.extend(resolved);
                                            next
                                        }
                                        "-prepend" => {
                                            let mut next = resolved;
                                            next.extend(old);
                                            next
                                        }
                                        "-appendifnew" => {
                                            let mut next = old;
                                            for r in resolved {
                                                if !next.iter().any(|x| x.as_str() == r.as_str()) {
                                                    next.push(r);
                                                }
                                            }
                                            next
                                        }
                                        _ => {
                                            // "-remove"：remove-set 语义（序保留）。
                                            old.into_iter()
                                                .filter(|x| {
                                                    !resolved
                                                        .iter()
                                                        .any(|r| r.as_str() == x.as_str())
                                                })
                                                .collect()
                                        }
                                    };
                                    let list = Value::from_list(&next_list);
                                    slot_my_call(interp, key, "Set", &[list])
                                }
                            }
                        }
                        // Slot_Unimplemented（类级缺省 Get/Set）：ABSTRACT_SLOT。
                        "Get" | "Set" => {
                            crate::interp::commands::list::set_error_code(
                                interp,
                                ec::TCL_OO_ABSTRACT_SLOT,
                            );
                            Err(Error::Msg("unimplemented".to_string()))
                        }
                        // Slot_Resolve：单参恒等（`should be "<typed> Resolve list"`）。
                        "Resolve" => {
                            if call_args.len() != 1 {
                                return Err(slot_wrong_args(
                                    typed,
                                    method,
                                    "list",
                                    call_args.len() + 1,
                                    2,
                                ));
                            }
                            Ok(call_args[0].clone())
                        }
                        // Slot_ResolveClass（mixin/superclass 槽的 resolverType）：
                        // GetClassInOuterContext——定义调用方 ns 解析类；失败剥
                        // 错误原样返回词（oo-33.5 钉形）。
                        "ResolveClass" => {
                            if call_args.len() != 1 {
                                return Err(slot_wrong_args(
                                    typed,
                                    method,
                                    "slotElement",
                                    call_args.len() + 1,
                                    2,
                                ));
                            }
                            let item = call_args[0].as_str();
                            match resolve_class_in_outer_context(interp, item) {
                                Some(canonical) => Ok(Value::from_str(&canonical)),
                                None => Ok(call_args[0].clone()),
                            }
                        }
                        // Slot_Unknown（oo::Slot 的 unknown 处理器）：无参/首词
                        // 非横杠 → --default-operation 转调；首词横杠 → next
                        //（穿到核心 unknown → unknown-method 错误，oo-33.4）。
                        "unknown" => {
                            if call_args.is_empty() || !call_args[0].as_str().starts_with('-') {
                                return slot_default_op(interp, key, call_args);
                            }
                            if index + 1 < chain.len() {
                                return exec_chain_entry(
                                    interp,
                                    key_id,
                                    method_id,
                                    index + 1,
                                    chain,
                                    call_args,
                                    typed,
                                    typed_val,
                                    false,
                                    private_view,
                                    ctx,
                                    unknown_hdr,
                                    false,
                                );
                            }
                            Err(unknown_method_error(
                                interp,
                                key,
                                typed,
                                method,
                                private_view,
                                ctx,
                            ))
                        }
                        _ => Ok(Value::empty()),
                    }
                }
                MethodKind::SlotAccessor { slot, word, which } => {
                    // oo-34 机制映射：slot 对象的 Get/Set/Resolve 存取适配器
                    //（ClassFilter_Get/ClassVars_Set 系）——存储 = **当前定义
                    // 语境**的对应槽位（GetClassDefineCmdContext 同构）；语境外
                    // = 语境错误（MONKEY_BUSINESS，oracle out-* 钉形）。
                    let _ = slot;
                    let Some(target) = interp.oo.define_stack.last().cloned() else {
                        crate::interp::commands::list::set_error_code(
                            interp,
                            ec::TCL_OO_MONKEY_BUSINESS,
                        );
                        return Err(Error::Msg(DEF_CONTEXT_ERR.to_string()));
                    };
                    match which {
                        SLOT_GETTER => {
                            if !call_args.is_empty() {
                                return Err(slot_wrong_args(
                                    typed,
                                    method,
                                    "",
                                    call_args.len() + 1,
                                    1,
                                ));
                            }
                            slot_read_storage(interp, &target, word)
                        }
                        SLOT_SETTER => {
                            if call_args.len() != 1 {
                                return Err(slot_wrong_args(
                                    typed,
                                    method,
                                    "list",
                                    call_args.len() + 1,
                                    2,
                                ));
                            }
                            let items: Vec<String> = call_args[0]
                                .as_list()
                                .unwrap_or_else(|| vec![call_args[0].clone()])
                                .iter()
                                .map(|v| v.as_str().to_string())
                                .collect();
                            slot_write_storage(interp, &target, word, items)?;
                            Ok(Value::empty())
                        }
                        _ => {
                            // 对象自有 Resolve 适配器仅 mixin/superclass 槽持有
                            //（resolverType = Slot_ResolveClass 同义）。
                            if call_args.len() != 1 {
                                return Err(slot_wrong_args(
                                    typed,
                                    method,
                                    "slotElement",
                                    call_args.len() + 1,
                                    2,
                                ));
                            }
                            let item = call_args[0].as_str();
                            match resolve_class_in_outer_context(interp, item) {
                                Some(canonical) => Ok(Value::from_str(&canonical)),
                                None => Ok(call_args[0].clone()),
                            }
                        }
                    }
                }
                MethodKind::PropAccessor { var, is_getter } => {
                    // TIP 558 标准属性访问器（Configurable_Getter/Setter 对应物，
                    // TclOOLookupObjectVar 的 namespace-only 面）：读/写对象命名
                    // 空间变量 `var`（clientData = property 定义词的原词）。
                    let ns_str = object_ns_of(interp, key).to_string();
                    interp.ensure_ns_materialized(&ns_str);
                    let var_key = format!("{}::{}", ns_str, var);
                    if is_getter {
                        if !call_args.is_empty() {
                            return Err(Error::wrong_args_with_usage(
                                typed,
                                2,
                                1 + call_args.len(),
                                "",
                            ));
                        }
                        interp.get_var(&var_key).map(|v| v.clone()).map_err(|_| {
                            Error::Msg(format!("can't read \"{}\": no such variable", var))
                        })
                    } else {
                        if call_args.len() != 1 {
                            return Err(Error::wrong_args_with_usage(
                                typed,
                                2,
                                1 + call_args.len(),
                                "value",
                            ));
                        }
                        interp
                            .set_var(&var_key, call_args[0].clone())
                            .map(|_| Value::empty())
                    }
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
                    let (proc_def, prelink) = {
                        // Hint only for chains straight from the stamp-checked
                        // memo; `next`/cold paths keep the live probe so a
                        // mid-body `variable` declaration is observed there.
                        let vars_hint = if fresh_chain {
                            entry.vars.as_ref()
                        } else {
                            None
                        };
                        memoised_proc_def(
                            interp,
                            &entry.owner,
                            key,
                            &entry.def,
                            method_id,
                            ns_id,
                            vars_hint,
                            entry.private_vars.as_ref(),
                        )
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
                        virtual_frame: false,
                        chain_invalid: false,
                        private_view,
                        ctx,
                        unknown_chain,
                    });
                    // FILTER_HANDLING 生命周期（tclOOCall.c TclOOInvokeContext +
                    // SetFilterFlags/ResetFilterFlags 回调同构）：filter 条目调
                    // 用置位；非 filter 条目 = 链条无 filter 段（fresh FH 链——
                    // 置位域内的 my 调用链不带 filter 段）时保持，有 filter 段
                    // （next 贯穿过滤段）则清位；条目调用结束恢复原值。
                    let was_fh_entry = interp.oo.filter_handling;
                    interp.oo.filter_handling = entry.is_filter
                        || (was_fh_entry && !chain.first().is_some_and(|e| e.is_filter));
                    let r = with_oo_name(interp, ns_id, |interp, ns| {
                        interp.call_proc(&proc_def, &args, typed, Some(ns))
                    });
                    interp.oo.filter_handling = was_fh_entry;
                    cleanup_active(interp);
                    args.clear();
                    if interp.oo.args_pool.len() < 8 {
                        interp.oo.args_pool.push(args);
                    }
                    r
                }
            }
        })
    })
}

/// Build the synthetic method [`ProcDef`] for `body` (already carrying
/// any `variable` link prefix).  The first parameter carries the invoked
/// method's name so arity errors read `wrong # args: should be
/// "obj m a b"` and `info level 0` is `obj m x`.
#[allow(clippy::too_many_arguments)]
pub(super) fn method_proc_def(
    body: &str,
    def_params: &[(String, Option<String>)],
    method: &str,
    src: Option<(Rc<str>, usize)>,
) -> ProcDef {
    let mut params: Vec<(String, Option<String>)> = vec![(method.to_string(), None)];
    params.extend(def_params.iter().cloned());
    ProcDef {
        params: Rc::from(params),
        body: Rc::from(body),
        statics: Rc::new(HashMap::default()),
        compiled: None,
        // OO 合成体 = 运行时构造（无定义词现场）——`type proc` 体相对
        //（X15/info-frame provenance 律）。
        // X15/info-frame：定义点锚定（method 定义词捕获的体 provenance
        // ——oo-22 机制映射；合成面 None = type proc 形）。
        src_file: src.as_ref().map(|(f, _)| Rc::clone(f)),
        body_base: src.as_ref().map(|(_, l)| *l).unwrap_or(0),
        lambda_term: None,
        synthetic_method_param: true,
        body_braced: false,
        src_anchored: false,
        body_cl: None,
        qualified_name: Some(Rc::from(if method.starts_with("::") {
            method.to_string()
        } else {
            format!("::{}", method)
        })),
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
pub(super) fn memoised_proc_def(
    interp: &mut Interp,
    owner: &Owner,
    key: &str,
    def: &MethodDef,
    method_id: u32,
    ns_id: u32,
    // perf-lint:expect(PERF009, reason = "memo keys on vars Rc pointer identity via Rc::ptr_eq")
    vars_hint: Option<&Rc<[String]>>,
    private_hint: Option<&Rc<[(String, usize)]>>,
) -> (Rc<ProcDef>, Option<crate::interp::FramePrelink>) {
    with_oo_name(interp, method_id, |interp, method| {
        with_oo_name(interp, ns_id, |interp, ns| {
            // The owner's live `variable` list, by identity: the memo keys on the
            // `Rc`'s pointer (a declaration replaces the vector wholesale), so the
            // per-call check is one pointer compare — no table-content walk.
            let vars: Option<Rc<[String]>> = match vars_hint {
                Some(v) => Some(Rc::clone(v)),
                None => owner_variables(interp, owner, key).cloned(),
            };
            let private: Option<Rc<[(String, usize)]>> = match private_hint {
                Some(p) => Some(Rc::clone(p)),
                None => owner_private_variables(interp, owner, key),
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
                    && match (&e.private, &private) {
                        (None, None) => true,
                        (Some(a), Some(b)) => Rc::ptr_eq(a, b),
                        _ => false,
                    }
            };
            // Hit: shared def + optional hot-links cache.  2-hit promotion via
            // `last_miss_ns`: single-pass sweeps over N objects use `Direct` with
            // zero persistent cache allocations, while any hot repeated instance
            // promotes into `hot_links` on its second call.
            let promote: Option<(Rc<ProcDef>, Rc<[crate::interp::MethodVarSpec]>)> = {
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
                                ns_id,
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
                    let mut pd = method_proc_def(body, &def.params, method, def.src.clone());
                    let shadows = interp.shadowed_tier1_folds();
                    let mathop_folds = interp.mathop_fold_heads();
                    let compiled = crate::interp::vm_exec::compile_proc_body_cl(
                        &pd.params,
                        body,
                        interp.tier1_epoch,
                        &shadows,
                        &mathop_folds,
                        !interp.debug.exec_traces.is_empty(),
                        None,
                        rtcl_parser::CompileDepth {
                            base_levels: interp.num_levels,
                            max_depth: interp.limits.max_call_depth,
                        },
                        interp.raw_strings,
                    );
                    if let Some(code) = &compiled {
                        interp.const_pool_insert(code);
                    }
                    pd.compiled = compiled;
                    let names: Vec<&str> = def.params.iter().map(|(p, _)| p.as_str()).collect();
                    let mut specs: Vec<crate::interp::MethodVarSpec> = vars_slice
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
                                target: None,
                                name: interp.syms.borrow_mut().intern(v.as_str()),
                                slot,
                                has_colons: v.contains(':'),
                            }
                        })
                        .collect();
                    if let Some(plist) = private.as_deref() {
                        for (pname, epoch) in plist {
                            if names.contains(&pname.as_str()) {
                                continue;
                            }
                            if specs
                                .iter()
                                .any(|s| interp.syms.borrow().get(s.name) == pname)
                            {
                                continue;
                            }
                            let slot = pd.compiled.as_ref().and_then(|c| {
                                c.locals().iter().position(|l| l == pname).map(|i| i as u32)
                            });
                            let suffix = format!("{} : {}", epoch, pname);
                            let target = interp.syms.borrow_mut().intern(&suffix);
                            let local = interp.syms.borrow_mut().intern(pname);
                            specs.push(crate::interp::MethodVarSpec {
                                target: Some(target),
                                name: local,
                                slot,
                                has_colons: true,
                            });
                        }
                    }
                    let specs: Rc<[crate::interp::MethodVarSpec]> = Rc::from(specs);
                    let proc_def = Rc::new(pd);
                    let mut memo = def.proc_memo.borrow_mut();
                    if memo.len() >= PROC_MEMO_MAX {
                        memo.pop_front();
                    }
                    let empty_specs = specs.is_empty();
                    memo.push_back(ProcMemoEntry {
                        vars: vars.clone(),
                        private: private.clone(),
                        method: method_id,
                        def: Rc::clone(&proc_def),
                        var_specs: Rc::clone(&specs),
                        hot_links: std::collections::VecDeque::new(),
                        last_miss_ns: if empty_specs { None } else { Some(ns_id) },
                    });
                    if empty_specs {
                        return (proc_def, None);
                    }
                    return (
                        proc_def,
                        Some(crate::interp::FramePrelink::Direct { ns_id, specs }),
                    );
                }
            };
            // 2-hit promotion into bounded `hot_links` (evict-oldest at cap 8).
            let links: Rc<[crate::interp::PrelinkEntry]> = Rc::from(
                var_specs
                    .iter()
                    .map(|spec| {
                        let spec_name = interp.syms.borrow().get(spec.name).to_string();
                        let (qualified, ns_part) = match spec.target {
                            Some(suffix) => {
                                let suf = interp.syms.borrow().get(suffix).to_string();
                                let base = ns.strip_prefix("::").unwrap_or(ns);
                                let q = if base.is_empty() {
                                    suf
                                } else {
                                    format!("{}::{}", base, suf)
                                };
                                let q_id = interp.syms.borrow_mut().intern(&q);
                                let ns_sym = interp.syms.borrow_mut().intern(ns);
                                (q_id, ns_sym)
                            }
                            None => crate::interp::commands::namespace::resolve_var_link(
                                interp, ns, &spec_name,
                            ),
                        };
                        crate::interp::PrelinkEntry {
                            name: spec.name,
                            qualified,
                            ns_part,
                            registered: core::cell::Cell::new(false),
                            slot: spec.slot,
                        }
                    })
                    .collect::<Vec<crate::interp::PrelinkEntry>>(),
            );
            {
                let mut memo = def.proc_memo.borrow_mut();
                if let Some(e) = memo.iter_mut().find(|e| same_identity(e)) {
                    if let Some(pos) = e.hot_links.iter().position(|(k, _)| *k == ns_id) {
                        e.hot_links.remove(pos);
                    }
                    if e.hot_links.len() >= PROC_HOT_LINKS_MAX {
                        e.hot_links.pop_front();
                    }
                    e.hot_links.push_back((ns_id, Rc::clone(&links)));
                }
            }
            (proc_def, Some(crate::interp::FramePrelink::Cached(links)))
        })
    })
}

/// TclOO_Object_LinkVar（tclOOBasic.c，oo-20 机制映射）：`variable`
/// 方法 = 对象命名空间变量到**当前作用域**的逐名链接（"?varName ...?"
/// ——无值配对，`my variable a b c` 是三个名字）。逐名顺序处理：
/// 名字含 `::` 非法（TCL UPVAR INVERTED）；数组元素形拒绝（TCL UPVAR
/// LOCAL_ELEMENT，can't define "a(b)"）；当前作用域已有值/数组容器的
/// 名字拒链（TCL UPVAR EXISTS，variable "x" already exists——
/// TclPtrMakeUpvar 的 !TclIsVarUndefined 检查）。Bug 2903811 后任何
/// varFrame 都可调（export variable，oo-20.13/14）：
/// - proc 帧 = variable 命令的帧链接臂逐名走（帧 upvars + 值种子）；
/// - ns 体/求值级 = C1 键链接（别名 = 当前作用域 canonical 键 → 对象
///   ns 键；rtcl 解析层链接咽喉 resolve_loc→follow_flat_key 的同落点
///   ——upvar eval 臂同机制，link_count 门让快径让位全链）。
/// TIP 500: the currently executing method entry's private declaration of
/// `name` → object-namespace key suffix `<epoch> : <name>`.
fn active_private_suffix(interp: &mut Interp, name: &str) -> Option<String> {
    let _ = interp;
    // 跳过当前 `varname`/`variable` 自身的内建条目——私有声明归属
    // **调用方方法**的声明类（TIP 500）。
    for a in interp.oo.active.iter().rev() {
        let Some(e) = a.chain.get(a.index) else {
            continue;
        };
        if matches!(
            &e.def.kind,
            MethodKind::Builtin("varname") | MethodKind::Builtin("variable")
        ) {
            continue;
        }
        let list = e.private_vars.as_ref()?;
        return list
            .iter()
            .find(|(n, _)| n == name)
            .map(|(n, id)| format!("{} : {}", id, n));
    }
    None
}

pub(super) fn oo_variable_method(
    interp: &mut Interp,
    obj_ns: &str,
    call_args: &[Value],
) -> Result<Value> {
    let caller_ns = interp
        .syms
        .borrow()
        .get(interp.current_namespace)
        .to_string();
    let objkey_prefix = format!("{obj_ns}::");
    for a in call_args {
        let name = a.as_str();
        let private_suffix = active_private_suffix(interp, name);
        if name.contains("::") {
            crate::interp::commands::list::set_error_code(interp, ec::TCL_UPVAR_INVERTED);
            return Err(Error::runtime(
                format!("variable name \"{name}\" illegal: must not contain namespace separator"),
                ErrorCode::Generic,
            ));
        }
        if crate::interp::util::split_array_ref(name).is_some() {
            crate::interp::commands::list::set_error_code(interp, ec::TCL_UPVAR_LOCAL_ELEMENT);
            return Err(Error::runtime(
                format!("can't define \"{name}\": name refers to an element in an array"),
                ErrorCode::Generic,
            ));
        }
        if interp.var_frame_idx().is_some() {
            // proc 帧：当前帧同名额已有值 → MakeUpvar 的 exists 拒链。
            let exists = interp
                .var_frame()
                .and_then(|f| crate::interp::vars::frame_local_get(f, name))
                .is_some_and(|v| !v.is_unset());
            if exists {
                crate::interp::commands::list::set_error_code(interp, ec::TCL_UPVAR_EXISTS);
                return Err(Error::Msg(format!("variable \"{name}\" already exists")));
            }
        } else {
            let alias_key = interp.canonical_global_in(&caller_ns, name);
            if alias_key == format!("{objkey_prefix}{name}") {
                crate::interp::commands::list::set_error_code(interp, ec::TCL_UPVAR_SELF);
                return Err(Error::Msg(
                    "can't upvar from variable to itself".to_string(),
                ));
            }
            if interp
                .var_arena
                .root()
                .get(&alias_key)
                .is_some_and(|v| v.has_value() || v.is_array())
            {
                crate::interp::commands::list::set_error_code(interp, ec::TCL_UPVAR_EXISTS);
                return Err(Error::Msg(format!("variable \"{name}\" already exists")));
            }
        }
        // 对象 ns 变量槽创建（TclObjLookupVar create=1 + NamespaceVar
        // 位——无值声明 = phantom 席位）。TIP 500：私有声明落 mangled
        // 键 `<epoch> : <name>`。
        let target_local = private_suffix.clone().unwrap_or_else(|| name.to_string());
        // 私有平键落**规范化**键（无前导 ::）——arena 键与 ovars 前缀同律。
        let objkey = match &private_suffix {
            Some(_) => format!("{}::{}{}", obj_ns.trim_start_matches(':'), "", target_local),
            None => format!("{objkey_prefix}{target_local}"),
        };
        interp.global_note_phantom(&objkey);
        if let Some(info) = interp.ns.namespaces.get_mut(obj_ns) {
            info.variables.insert(target_local.clone());
        }
        if let (Some(_), Some(fi)) = (&private_suffix, interp.var_frame_idx()) {
            // 私有目标：直接的帧链接（本地名 = name，目标键 = mangled）。
            let name_sym = interp.syms.borrow_mut().intern(name);
            if let Some(crate::interp::UpvarLink::Global(g)) =
                interp.frames[fi].upvars.get(&name_sym).cloned()
            {
                if interp.syms.borrow().get(g) == objkey.as_str() {
                    continue;
                }
            }
            let slot = interp.frames[fi].slot_index_of(name).map(|i| i as u32);
            let glink = crate::interp::UpvarLink::Global(interp.syms.borrow_mut().intern(&objkey));
            interp.degrade_frame_link_sym(fi, name_sym, slot, &glink);
            let seed = interp
                .global_get(&objkey)
                .cloned()
                .or_else(|| interp.global_get(name).cloned());
            if let Some(v) = seed {
                crate::interp::vars::frame_local_insert(
                    &mut interp.frames[fi],
                    name.to_string(),
                    v,
                );
            }
            interp.frames[fi].upvars.insert(name_sym, glink);
            interp.shadow_prelink_var(fi, name);
            crate::interp::vars::frame_log_link(&mut interp.frames[fi], name);
        } else if interp.var_frame_idx().is_some() {
            // variable 命令的帧链接臂逐名走（链接落帧 upvars + 值种子）。
            let ns_id = interp.syms.borrow_mut().intern(obj_ns);
            let prev = std::mem::replace(&mut interp.current_namespace, ns_id);
            let one = [Value::from_str("variable"), a.clone()];
            let r = interp.dispatch_values(&one);
            interp.current_namespace = prev;
            r?;
        } else {
            // C1：链接落别名条目（Var.link = 目标平键）；同目标静默
            // 无操作（set_link false）。
            let alias_key = interp.canonical_global_in(&caller_ns, name);
            let target_sym = interp.syms.borrow_mut().intern(objkey.as_str());
            interp.var_arena.root_mut().set_link(&alias_key, target_sym);
            // 顶层 slot 缓存存有全局副本——链接改写读写落点后失效
            //（upvar eval 臂同律）。
            interp.top_flush();
            interp.top_slots = None;
        }
    }
    Ok(Value::empty())
}

pub(super) fn object_ns_id_of(interp: &Interp, key: &str) -> u32 {
    if let Some(o) = interp.oo.obj_get(key) {
        return o.ns;
    }
    interp.oo.root_ns_id
}

pub(super) fn object_ns_of<'a>(interp: &'a Interp, key: &str) -> &'a str {
    if let Some(o) = interp.oo.obj_get(key) {
        return interp.oo.name_of(o.ns);
    }
    "::"
}

/// Is the entry still the resolution this invocation would recompute?
pub(super) fn cache_entry_live(
    interp: &Interp,
    c: &OoCallCache,
    typed_val: &Value,
    method_val: &Value,
) -> bool {
    c.stamp == interp.oo.mutation_ctr
        && c.typed.same_allocation(typed_val)
        && c.method.same_allocation(method_val)
        && interp.oo.lookup_name(lookup_ns(interp).as_str()) == Some(c.ns)
}

/// Two-entry probe for the `my` dispatcher's set.  `ctx_id` = TIP 500
/// 私有调用语境（缓存链随语境变，按值校验）。
pub(super) fn my_cache_hit(
    interp: &Interp,
    typed_val: &Value,
    method_val: &Value,
    ctx_id: u32,
) -> Option<usize> {
    for i in 0..2 {
        if let Some(c) = &interp.oo.caches.my_slots[i] {
            if c.ctx == ctx_id && cache_entry_live(interp, c, typed_val, method_val) {
                return Some(i);
            }
        }
    }
    None
}

/// TIP 500 私有调用语境（oo-39 机制映射，oracle TclOOInvokeObject 的
/// callerContext 面）：`my` 分派时**调用方方法帧**（ActiveMethod 顶条
/// 且帧仍在栈）的当前链条目 owner = 调用方声明类/对象。对象自有方法
/// 仅当其声明对象 == 被调对象才携带（oPtr == mPtr->declaringObjectPtr）。
pub(super) fn my_call_ctx(interp: &Interp, key: &str) -> Option<Owner> {
    let act = interp.oo.active.last()?;
    if act.frame_depth + 1 != interp.frames.len() {
        return None;
    }
    match act.chain.get(act.index).map(|e| e.owner) {
        Some(Owner::Object) => {
            let caller_obj = interp.oo.name_of(act.obj);
            if caller_obj == key {
                Some(Owner::Object)
            } else {
                None
            }
        }
        Some(Owner::Class(cid)) => Some(Owner::Class(cid)),
        None => None,
    }
}

/// Build an entry for the current resolution (the caller only fills after
/// a miss, so no stale-match handling is needed).
pub(super) fn cache_entry(
    interp: &mut Interp,
    typed_val: &Value,
    method_val: &Value,
    key_id: u32,
    method_id: u32,
    ctx_id: u32,
    // perf-lint:expect(PERF009, reason = "clones shared chain Rc into OoCallCache entry")
    chain: &Rc<[ChainEntry]>,
) -> OoCallCache {
    let ns_id = {
        let ns = lookup_ns(interp);
        // Copy out only if not already interned (lookup avoids mutating).
        if let Some(id) = interp.oo.lookup_name(ns.as_str()) {
            id
        } else {
            let owned = ns.to_string();
            interp.oo.intern_name(&owned)
        }
    };
    OoCallCache {
        ns: ns_id,
        stamp: interp.oo.mutation_ctr,
        typed: typed_val.clone(),
        method: method_val.clone(),
        key: key_id,
        method_id,
        ctx: ctx_id,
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
fn torn_down_error(interp: &mut Interp, method: &str) -> Error {
    crate::interp::commands::list::set_error_code(interp, &ec::lookup_method(method));
    Error::Msg(format!(
        "impossible to invoke method \"{method}\": no defined method or unknown method"
    ))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn invoke_method(
    interp: &mut Interp,
    key: &str,
    method: &str,
    method_val: &Value,
    call_args: &[Value],
    typed: &str,
    typed_val: &Value,
    include_private: bool,
    // TIP 500 私有调用语境（oo-39）：`my` 分派从**调用方方法帧**取
    // （ActiveMethod 顶条的 owner = 调用方声明类/对象——oracle 的
    // framePtr->clientData CurrentlyInvoked 面）；公用分派 None。
    ctx: Option<Owner>,
) -> Result<Value> {
    if interp.oo.torn_down.contains(key) {
        return Err(torn_down_error(interp, method));
    }
    // D-41⑤：对象级 hidden 的方法对外部调用视同未定义（my 私有调用
    // 不受限——tclsh unexport 只对外）。tclsh 实测（2026-11-15 p1/p2）：
    // hidden 方法调用仍**先进 filter**（filter 链可含对象级 hidden 的
    // 方法——filter 名在私有视图解析），filter 用尽才落 unknown 错误，
    // 故此处不再提前返回，交给链空兜底。
    // TIP 500：**公用分派同样携带调用方语境**（TclOOGetCallContext 的
    // contextCls/contextObj 不分公用/私有——oo-39.5 的 $other x 面：
    // 同类方法可调他对象的私有方法）——ctx 未显式给定时取调用方帧。
    let lctx = ctx.or_else(|| my_call_ctx(interp, key));
    let (chain0, method_id) = chain_for(interp, key, method, include_private, lctx);
    // DCM internal 不能作为公开入口：无用户公开实现时走 FORCE_UNKNOWN
    // 面（`next` 从用户实现能继续到它——oo-18.5；裸公开调用报未知）。
    let public_internal = !include_private && chain0.first().is_some_and(|e| e.internal);
    // D-41②：filter 前置进链——对象 filters 最先、类链 filter 按
    // linearize 序（最具体先），每个 filter 名在对象全链上解析取其
    // 最具体实现。filter 体内 `next` 顺着 (filter…→真实方法) 走，
    // 无 next 则其返回值即调用结果（tclsh probe: F + 空结果）。filter
    // 拦截**未知方法**调用（tclsh: filter 存在时 o whatever 也进
    // filter——D-41①② 交互）；链空且无 filter 才走 unknown 转调。
    // create/new/destroy 与私有调用不过滤。
    // filter 门（oo-14.7 机制面，2026-12-10 pmyf 钉形）：**my 调用同样
    // 进 filter**（oracle 的  被拦——TclOOGetCallContext 的
    // doFilters 不分公用/私有）；create/new/destroy/destructor/
    // constructor（SPECIAL 面）不过滤。
    // FILTER_HANDLING（oo-12.4-6 机制面）：filter 体内（含其嵌套调用
    // 动态域——链条无 filter 段者保持置位）新建的方法调用不进 filter。
    let was_fh = interp.oo.filter_handling;
    let chain = if public_internal {
        Rc::clone(&interp.oo.caches.empty_chain)
    } else if !was_fh
        // destroy 是普通核心方法（12.2/12.8：对象/类 filter 拦截
        // destroy 调用）；SPECIAL 面只有构造/析构。
        && !matches!(method, "create" | "new" | "destructor" | "constructor")
    {
        // Fast gate: skip the filter walk completely when neither the
        // receiver nor any live class defines filters (the common case —
        // zero allocs).
        let any_obj_filters = interp
            .oo
            .obj_get(key)
            .is_some_and(|o| !o.filters().is_empty());
        let mut fdecl: Vec<(String, String)> = Vec::new();
        if any_obj_filters || interp.oo.has_any_class_filter {
            // AddClassFiltersToCallContext 序（oo-14.3/5/7 机制映射）：
            // 对象 mixin 类链的 filter 名收集（mixins 先序递归——mixin
            // 的 mixin filter 参与）→ 对象自有 filters → selfCls 走序
            // （collect_filter_names 与方法链同走序）；名字集去重
            // （doneFilters 的 isNew 律——同名 filter 只解析一次）。
            if let Some(o) = interp.oo.obj_get(key) {
                for m in o.mixins() {
                    let mut seen: Vec<(String, String)> = Vec::new();
                    collect_filter_names(interp, m, 0, &mut seen);
                    for pf in seen {
                        if !fdecl.iter().any(|(n, _)| n == &pf.0) {
                            fdecl.push(pf);
                        }
                    }
                }
                for f in o.filters() {
                    if !fdecl.iter().any(|(n, _)| n == f) {
                        fdecl.push((f.clone(), key.to_string()));
                    }
                }
            }
            if interp.oo.has_any_class_filter {
                let chain_root = interp
                    .oo
                    .obj_get(key)
                    .map(|o| interp.oo.name_of(o.class).to_string())
                    .unwrap_or_else(|| key.to_string());
                let mut seen: Vec<(String, String)> = Vec::new();
                collect_filter_names(interp, &chain_root, 0, &mut seen);
                for pf in seen {
                    if !fdecl.iter().any(|(n, _)| n == &pf.0) {
                        fdecl.push(pf);
                    }
                }
            }
        }
        if fdecl.is_empty() {
            chain0
        } else {
            // 每个名字一次，解析 = 全链方法走（**私有视图**——tclsh
            // g5/g6：filter +h 自身被 unexport 后照常拦截；p1：对象级
            // hidden 的 filter 同样生效），**每个实现条目**入 filter 段
            // （AddSimpleChainToCallContext 的逐实现入链——14.7 的
            // per-declarer 面由名字级收集 + 全实现展开合成；实现条目
            // 走序 = 类访问序）。
            let mut filter_entries: Vec<ChainEntry> = Vec::new();
            for (f, declarer) in &fdecl {
                let declarer_id = interp.oo.lookup_name(declarer);
                let (fchain, _) = chain_for(interp, key, f, true, None);
                for mut e in fchain.iter().cloned() {
                    e.is_filter = true;
                    e.filter_declarer = declarer_id;
                    // 链条目自身的方法名 = filter 名（self method/
                    // 描述符按条目报告，而非被拦截的 target 名）。
                    e.name = f.clone();
                    filter_entries.push(e);
                }
            }
            if filter_entries.is_empty() {
                chain0
            } else {
                filter_entries.extend(chain0.iter().cloned());
                Rc::from(filter_entries)
            }
        }
    } else {
        chain0
    };
    if chain.is_empty() {
        // D-41①：未命中转调 unknown 链（GetCallContext 的 FORCE_UNKNOWN
        // 臂：flags=0 + contextCls=NULL——非真私有视图（internal 入链）、
        // 语境私有**不**入回退链、无 filter）。链 = 用户 unknown 实现 +
        // ::oo::Slot unknown（Slot_Unknown）+ ::oo::object 核心 unknown
        //（错误生成器，oo-24 机制映射）。
        let (uchain, umethod_id) = chain_for(interp, key, "unknown", true, None);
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
                include_private,
                lctx,
                1,
                true,
            );
        }
        // 清单语境 = lctx（调用方方法帧——TclOOUnknownMethod 的
        // framePtr->clientData 面；oo-39.6 的 $other y must-be 含私有 x）。
        return Err(unknown_method_error(
            interp,
            key,
            typed,
            method,
            include_private,
            lctx,
        ));
    }
    let key_id = interp.oo.intern_name(key);
    if include_private {
        let idx = (interp.oo.caches.my_slot_next & 1) as usize;
        interp.oo.caches.my_slot_next = (idx as u8 + 1) & 1;
        let ctx_id = ctx
            .map(|o| match o {
                Owner::Object => interp.oo.lookup_name(key).unwrap_or(0),
                Owner::Class(cid) => cid,
            })
            .unwrap_or(0);
        let entry = cache_entry(
            interp, typed_val, method_val, key_id, method_id, ctx_id, &chain,
        );
        interp.oo.caches.my_slots[idx] = Some(entry);
    } else {
        let obj_ctx_id = lctx
            .map(|o| match o {
                Owner::Object => interp.oo.lookup_name(key).unwrap_or(0),
                Owner::Class(cid) => cid,
            })
            .unwrap_or(0);
        let entry = cache_entry(
            interp, typed_val, method_val, key_id, method_id, obj_ctx_id, &chain,
        );
        interp.oo.caches.obj_slot = Some(entry);
    }
    exec_chain_entry(
        interp,
        key_id,
        method_id,
        0,
        &chain,
        call_args,
        typed,
        typed_val,
        true,
        include_private,
        lctx,
        2,
        false,
    )
}

/// FORCE_UNKNOWN（TclOOObjectCmdCore objc<2 臂与 slot 定义词无参形共
/// 用）：unknown 链（flags=0 非真私有视图、语境私有不入、无 filter）。
/// 链空 = 调用方形态的 wrong-args（oracle `should be "<typed> method
/// ?arg ...?"`——核心 unknown 无参 wrong-args 同形，单一出口）。
pub(super) fn invoke_unknown_chain(
    interp: &mut Interp,
    key: &str,
    typed: &str,
    private_view: bool,
    ctx: Option<Owner>,
    unknown_hdr: usize,
) -> Result<Value> {
    let key_id = match interp.oo.lookup_name(key) {
        Some(id) => id,
        None => return Err(Error::invalid_command(typed)),
    };
    let typed_val = Value::from_str(typed);
    let (uchain, umethod_id) = chain_for(interp, key, "unknown", true, None);
    if uchain.is_empty() {
        return Err(Error::wrong_args_with_usage(
            typed,
            2,
            1,
            "method ?arg ...?",
        ));
    }
    exec_chain_entry(
        interp,
        key_id,
        umethod_id,
        0,
        &uchain,
        &[],
        typed,
        &typed_val,
        false,
        private_view,
        ctx,
        unknown_hdr,
        true,
    )
}

/// The memoised [`build_chain`] for this invocation context.  Single flat
/// `(target, method, ChainKind, ctx)` lookup under `OoCaches::chains`./// The memoised [`build_chain`] for this invocation context.  Single flat
/// `(target, method, ChainKind, ctx)` lookup under `OoCaches::chains`.

/// The memoised [`build_chain`] for this invocation context.  Single flat
/// `(target, method, ChainKind, ctx)` lookup under `OoCaches::chains`.
/// `ctx` = TIP 500 私有调用语境（None = 公用调用）。
pub(super) fn chain_for(
    interp: &mut Interp,
    key: &str,
    method: &str,
    include_private: bool,
    ctx: Option<super::Owner>,
) -> (Rc<[ChainEntry]>, u32) {
    // Plain instances (no per-object methods, mixins, or hidden list)
    // share their class's instance-chain entries in `caches.chains`.
    let plain_class: Option<u32> = interp
        .oo
        .obj_get(key)
        .filter(|o| o.is_plain_dispatch())
        .map(|o| o.class);
    let kind = match (plain_class.is_some(), include_private) {
        (true, true) => ChainKind::ClassPrivate,
        (true, false) => ChainKind::ClassPublic,
        (false, true) => ChainKind::ObjPrivate,
        (false, false) => ChainKind::ObjPublic,
    };
    let ctxu = ctx
        .map(|o| match o {
            super::Owner::Object => interp.oo.lookup_name(key).unwrap_or(0),
            super::Owner::Class(cid) => cid,
        })
        .unwrap_or(0);
    {
        let target_opt = plain_class.or_else(|| interp.oo.lookup_name(key));
        let method_opt = interp.oo.lookup_name(method);
        if let (Some(target), Some(method_id)) = (target_opt, method_opt) {
            let ck = ChainCacheKey {
                target,
                method: method_id,
                kind,
                ctx: ctxu,
            };
            if let Some(chain) = interp.oo.caches.get_chain(ck, interp.oo.mutation_ctr) {
                return (chain, method_id);
            }
        }
    }
    let built = build_chain(interp, key, method, include_private, ctx);
    let chain = if built.is_empty() {
        Rc::clone(&interp.oo.caches.empty_chain)
    } else {
        Rc::from(built)
    };
    let target = plain_class.unwrap_or_else(|| interp.oo.intern_name(key));
    let method_id = interp.oo.intern_name(method);
    let ck = ChainCacheKey {
        target,
        method: method_id,
        kind,
        ctx: ctxu,
    };
    interp
        .oo
        .caches
        .put_chain(ck, interp.oo.mutation_ctr, Rc::clone(&chain));
    (chain, method_id)
}

// ── the object dispatcher ──────────────────────────────────────────────

pub(super) extern "Rust" fn cmd_oo_object(interp: &mut Interp, args: &[Value]) -> Result<Value> {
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
    // the arity error below.  TIP 500：缓存命中按**调用语境**校验（链随
    // 语境变——语境 = 调用方方法帧 owner 对被调对象的可见面，须先解
    // 析键再探缓存）。
    let key_id = match resolve_object_key_id(interp, typed) {
        Some(k) => k,
        None => return Err(Error::invalid_command(typed)),
    };
    // Namespace-teardown window (Bug 7842f33a5c): the object's class
    // reference is already released, so no method lookup can succeed.
    if args.len() >= 2 && interp.oo.torn_down.contains(interp.oo.name_of(key_id)) {
        return Err(torn_down_error(interp, args[1].as_str()));
    }
    if args.len() >= 2 {
        let fast_ctx_id = match my_call_ctx(interp, &interp.oo.name_of(key_id)) {
            Some(Owner::Class(cid)) => cid,
            _ => 0,
        };
        if let Some(c) = interp.oo.caches.obj_slot.as_ref() {
            if c.ctx == fast_ctx_id && cache_entry_live(interp, c, &args[0], &args[1]) {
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
                    false,
                    None,
                    2,
                    true,
                );
                return r;
            }
        }
    }
    if args.len() < 2 {
        // FORCE_UNKNOWN（objc<2 臂，TclOOObjectCmdCore）：unknown 链
        //（用户 unknown 无参被调 / 核心 unknown wrong-args——oracle
        // `o`/`my` 无方法词钉形）。
        return with_oo_name(interp, key_id, |interp, key| {
            invoke_unknown_chain(interp, key, typed, false, None, 1)
        });
    }
    let method = args[1].as_str();
    with_oo_name(interp, key_id, |interp, key| {
        invoke_method(
            interp,
            key,
            method,
            &args[1],
            &args[2..],
            typed,
            &args[0],
            false,
            None,
        )
    })
}

// ── my / self / next ───────────────────────────────────────────────────

// ── 9.1 configurable properties ─────────────────────────────────────

/// find_class_props（tclOOProp.c FindClassProps 对应物）：本类侧列 →
/// mixins 先序 → superclasses（多超循环；单超尾递归同序）；根
/// ::oo::object 的自有列计入后不再上溯（ROOT_OBJECT 位）。
pub(super) fn find_class_props(
    interp: &Interp,
    class: &str,
    writable: bool,
    acc: &mut Vec<String>,
    depth: usize,
) {
    if depth > 64 {
        return;
    }
    let Some(cl) = interp.oo.class_of(class) else {
        return;
    };
    let side = if writable {
        &cl.properties.writable
    } else {
        &cl.properties.readable
    };
    for n in side {
        if !acc.contains(n) {
            acc.push(n.clone());
        }
    }
    if class == "::oo::object" {
        return;
    }
    for m in &cl.mixins {
        find_class_props(interp, m, writable, acc, depth + 1);
    }
    for sup in &cl.superclasses {
        find_class_props(interp, sup, writable, acc, depth + 1);
    }
}

/// GetAllObjectProperties 对应物（对象侧全集）：对象自有列 → mixin 类
/// 链 → selfCls 类链；排序去重。
pub(super) fn all_object_props(interp: &Interp, key: &str, writable: bool) -> Vec<String> {
    let mut acc: Vec<String> = Vec::new();
    if let Some(o) = interp.oo.obj_get(key) {
        if let Some(ps) = o.properties() {
            let side = if writable { &ps.writable } else { &ps.readable };
            for n in side {
                if !acc.contains(n) {
                    acc.push(n.clone());
                }
            }
        }
        for m in o.mixins() {
            find_class_props(interp, m, writable, &mut acc, 0);
        }
        let cls = interp.oo.name_of(o.class).to_string();
        find_class_props(interp, &cls, writable, &mut acc, 0);
    }
    acc.sort();
    acc
}

/// GetAllClassProperties 对应物（立体对象：selfCls = 该类，无对象自
/// 有列）；排序去重。
pub(super) fn all_class_props(interp: &Interp, class_key: &str, writable: bool) -> Vec<String> {
    let mut acc: Vec<String> = Vec::new();
    find_class_props(interp, class_key, writable, &mut acc, 0);
    acc.sort();
    acc
}

/// Tcl_GetIndexFromObj 的 exact/唯一前缀匹配（位置；None = 未命中）。
fn index_pos(candidates: &[String], typed: &str) -> Option<usize> {
    if let Some(p) = candidates.iter().position(|c| c == typed) {
        return Some(p);
    }
    let hits: Vec<usize> = candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| c.starts_with(typed))
        .map(|(i, _)| i)
        .collect();
    if hits.len() == 1 {
        Some(hits[0])
    } else {
        None
    }
}

/// GetPropertyName 对应物（configure 的属性名解析）：本侧全集 exact/
/// 前缀唯一匹配；未命中 → 对侧查找（命中 = `property "{name}" is
/// {read|write} only`，errorCode 沿本侧 INDEX 面——RestoreInterpState
/// 的恢复序）；对侧也未命中 = 本侧菜单错误（Oxford 逗号面）。
fn prop_lookup(interp: &mut Interp, key: &str, typed: &str, writable: bool) -> Result<String> {
    let candidates = all_object_props(interp, key, writable);
    if let Some(i) = index_pos(&candidates, typed) {
        return Ok(candidates[i].clone());
    }
    let other = all_object_props(interp, key, !writable);
    if let Some(i) = index_pos(&other, typed) {
        crate::interp::commands::list::set_error_code(
            interp,
            &crate::interp::error_code::lookup_index("property", typed),
        );
        return Err(Error::Msg(format!(
            "property \"{}\" is {} only",
            other[i],
            if writable { "read" } else { "write" }
        )));
    }
    let menu = render_or_list_oxford(&candidates);
    crate::interp::commands::list::set_error_code(
        interp,
        &crate::interp::error_code::lookup_index("property", typed),
    );
    Err(Error::Msg(if candidates.is_empty() {
        format!("bad property \"{}\": no valid options", typed)
    } else {
        format!("bad property \"{}\": must be {}", typed, menu)
    }))
}

/// ReadProperty 对应物：`<objns>::my <ReadProp{存储名}>`（TclOOPrivateObjectCmd
/// 的 fPtr->myName 面——全限定 my 命令、无私有语境）；break/continue
/// 控制流 = 配置面错误（X13/ooProp-3.17-3.21 钉形）。
pub(super) fn cfg_get(interp: &mut Interp, obj_key: &str, stored: &str) -> Result<Value> {
    let impl_name = format!("<ReadProp{}>", stored);
    let mycmd = format!("{}::my", object_ns_of(interp, obj_key));
    let r = interp.dispatch_values(&[Value::from_str(&mycmd), Value::from_str(&impl_name)]);
    match r {
        Err(e) if e.is_continue() || e.is_break() => {
            let what = if e.is_continue() { "continue" } else { "break" };
            Err(Error::Msg(format!(
                "property getter for {} did a {}",
                stored, what
            )))
        }
        other => other,
    }
}

/// WriteProperty 对应物：`<objns>::my <WriteProp{存储名}> value`。
pub(super) fn cfg_set(
    interp: &mut Interp,
    obj_key: &str,
    stored: &str,
    value: Value,
) -> Result<Value> {
    let impl_name = format!("<WriteProp{}>", stored);
    let mycmd = format!("{}::my", object_ns_of(interp, obj_key));
    let r = interp.dispatch_values(&[Value::from_str(&mycmd), Value::from_str(&impl_name), value]);
    match r {
        Err(e) if e.is_continue() || e.is_break() => {
            let what = if e.is_continue() { "continue" } else { "break" };
            Err(Error::Msg(format!(
                "property setter for {} did a {}",
                stored, what
            )))
        }
        other => other,
    }
}

/// oo::configurable 的 `configure` 方法（tclOOProp.c
/// TclOO_Configurable_Configure 对应物）：空 = 全读（排序侧列 → 名值
/// 交替列表）；1 参 = 读；2 参 = 写；偶多参 = 逐对写；奇多参 =
/// `{typed} configure ?-option value ...?` 元数面。忙旗 =
/// 非 yieldable C 帧对应物（ooProp-5.x）。
pub(super) fn cmd_configure(
    interp: &mut Interp,
    obj_key: &str,
    args: &[Value],
    typed: &str,
) -> Result<Value> {
    let saved = interp.oo.prop_cfg_busy;
    interp.oo.prop_cfg_busy = true;
    let r = configure_impl(interp, obj_key, args, typed);
    interp.oo.prop_cfg_busy = saved;
    r
}

fn configure_impl(
    interp: &mut Interp,
    obj_key: &str,
    args: &[Value],
    typed: &str,
) -> Result<Value> {
    if args.is_empty() {
        // 全读：排序 readable 全集逐名读（C 的 dict 构造——名值交替）。
        let names = all_object_props(interp, obj_key, false);
        let mut out: Vec<Value> = Vec::new();
        for name in &names {
            let v = cfg_get(interp, obj_key, name)?;
            out.push(Value::from_str(name));
            out.push(v);
        }
        return Ok(Value::from_list(&out));
    }
    if args.len() == 1 {
        let stored = prop_lookup(interp, obj_key, args[0].as_str(), false)?;
        return cfg_get(interp, obj_key, &stored);
    }
    if args.len() % 2 != 0 {
        return Err(Error::wrong_args_with_usage(
            &format!("{} configure", typed),
            2,
            args.len() + 1,
            "?-option value ...?",
        ));
    }
    let mut i = 0;
    while i < args.len() {
        let stored = prop_lookup(interp, obj_key, args[i].as_str(), true)?;
        cfg_set(interp, obj_key, &stored, args[i + 1].clone())?;
        i += 2;
    }
    Ok(Value::empty())
}

/// `::oo::Helpers::classvariable` (and its per-object hidden spelling):
/// link local names to variables in the namespace of the class that
/// defined the running method (all instances share it). Mirrors
/// TclOOClassVariableObjCmd (tclOOBasic.c:1855).
pub(super) extern "Rust" fn cmd_oo_classvariable(
    interp: &mut Interp,
    args: &[Value],
) -> Result<Value> {
    if args.len() < 2 {
        return Err(Error::wrong_args_with_usage(
            "classvariable",
            2,
            args.len(),
            "name ...",
        ));
    }
    let act = interp.oo.active.last().cloned();
    let owner = act
        .as_ref()
        .and_then(|a| a.chain.get(a.index).map(|e| e.owner));
    let ns = match owner {
        Some(Owner::Class(cid)) => interp
            .oo
            .obj_get(interp.oo.name_of(cid))
            .map(|x| interp.oo.name_of(x.ns).to_string()),
        _ => None,
    };
    let ns = match ns {
        Some(ns) => ns,
        None => {
            crate::interp::commands::list::set_error_code(interp, ec::TCL_OO_UNMATCHED_CONTEXT);
            return Err(Error::Msg("method not defined by a class".to_string()));
        }
    };
    // tclOOBasic.c:1889-1907: reject array-element-looking and
    // namespace-qualified names before installing any links.
    for a in &args[1..] {
        let v = a.as_str();
        let looks_element = v.find('(').is_some_and(|i| v[i + 1..].contains(')'));
        if looks_element {
            crate::interp::commands::list::set_error_code(interp, ec::TCL_UPVAR_LOCAL_ELEMENT);
            return Err(Error::Msg(format!(
                "bad variable name \"{}\": can't create a scalar variable that looks like an array element",
                v
            )));
        }
        if v.contains("::") {
            crate::interp::commands::list::set_error_code(interp, ec::TCL_UPVAR_LOCAL_ELEMENT);
            return Err(Error::Msg(format!(
                "bad variable name \"{}\": can't create a local variable with a namespace separator in it",
                v
            )));
        }
    }
    let prev = interp.current_namespace;
    interp.current_namespace = interp.syms.borrow_mut().intern(&ns);
    let mut r = Ok(Value::empty());
    for a in &args[1..] {
        let one = [Value::from_str("variable"), a.clone()];
        if let Err(e) = crate::interp::commands::namespace::cmd_variable(interp, &one) {
            r = Err(e);
            break;
        }
    }
    interp.current_namespace = prev;
    r
}

/// 当前方法语境的对象命名空间（TclOOCallback/TclOOLink 的语境探针
/// 同族——`interp.oo.active` 栈顶）。None = 不在方法内。
pub(crate) fn active_obj_ns(interp: &Interp) -> Option<String> {
    let a = interp.oo.active.last()?;
    Some(
        interp
            .oo
            .obj_get(interp.oo.name_of(a.obj))
            .map(|x| interp.oo.name_of(x.ns).to_string()),
    )
    .flatten()
}

/// 9.1 `::oo::Helpers::mymethod`/`::oo::Helpers::callback`
/// （TclOOCallbackObjCmd——两者同实现）：生成 `<objns>::my <name>
/// ?arg...?` 命令前缀（oracle 钉形 2026-12-04：
/// `{::oo::Obj22::my m x y}`）。方法外 → `<cmd> may only be called
/// from inside a method`。
fn oo_callback_impl(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let typed = args[0].as_str();
    let ns = active_obj_ns(interp)
        .ok_or_else(|| Error::Msg(format!("{} may only be called from inside a method", typed)))?;
    let mut out = vec![Value::from_str(&format!("{}::my", ns))];
    out.extend_from_slice(&args[1..]);
    Ok(Value::from_list(&out))
}

pub(crate) extern "Rust" fn cmd_oo_mymethod(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    oo_callback_impl(interp, args)
}

pub(crate) extern "Rust" fn cmd_oo_callback(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    oo_callback_impl(interp, args)
}

/// 9.1 `::oo::Helpers::link ?name...?` (TclOOLinkObjCmd,
/// tclOOBasic.c:1279): creates alias commands forwarding to this object's
/// `my` command with the method name appended. Each argument is a
/// 1-or-2-element list {source ?destination?}; relative source names are
/// resolved in the object namespace.
pub(crate) extern "Rust" fn cmd_oo_link(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let act =
        interp.oo.active.last().cloned().ok_or_else(|| {
            Error::Msg("link may only be called from inside a method".to_string())
        })?;
    let ns = active_obj_ns(interp)
        .ok_or_else(|| Error::Msg("link may only be called from inside a method".to_string()))?;
    let my_cmd = format!("{}::my", ns);
    // The virtual my command lives for the object unless it was renamed
    // or detached.
    let my_exists = interp.oo.my_commands.contains_key(&my_cmd)
        || interp.oo.resolve_virtual_my_owner(&my_cmd).is_some();
    if !my_exists {
        return Err(Error::Msg(
            "cannot link to non-existent callback handle".to_string(),
        ));
    }
    let owner = interp.oo.name_of(act.obj).to_string();
    for raw in &args[1..] {
        let l = match raw.as_list_strict() {
            Ok(l) => l,
            Err(e) => return Err(Error::runtime(e.message, crate::error::ErrorCode::Generic)),
        };
        let (src, dst) = match l.len() {
            1 => (l[0].as_str().to_string(), l[0].as_str().to_string()),
            2 => (l[0].as_str().to_string(), l[1].as_str().to_string()),
            _ => {
                return Err(Error::Msg(
                    "bad link description; must only have one or two elements".to_string(),
                ));
            }
        };
        let full_src = if src.starts_with("::") {
            src
        } else {
            format!("{}::{}", ns, src)
        };
        let alias_args = [
            Value::from_str("alias"),
            Value::from_str(&full_src),
            Value::from_str(&my_cmd),
            Value::from_str(&dst),
        ];
        super::super::introspect::cmd_alias(interp, &alias_args)?;
        let list = interp.oo.linked_cmds.entry(owner.clone()).or_default();
        if !list.iter().any(|x| x == &full_src) {
            list.push(full_src);
        }
    }
    Ok(Value::empty())
}

/// Delete alias commands created by `link` for object `owner` (called when
/// the object's `my` command is deleted/renamed away, tclOO.c MyDeleted).
pub(crate) fn cleanup_linked_cmds(interp: &mut Interp, owner: &str) {
    let Some(cmds) = interp.oo.linked_cmds.remove(owner) else {
        return;
    };
    for src in cmds {
        interp.aliases.remove(&src);
        if interp.cmd.builtin_remove(&src).is_some() {
            interp.command_categories.remove(&src);
            interp.command_meta.remove(&src);
            interp.note_delete_command(&src);
        }
        interp
            .sub
            .alias_tokens
            .retain(|_, k| k.as_str() != src.as_str());
    }
    interp.invalidate(InvalidationReason::TableMutated);
}

pub(super) extern "Rust" fn cmd_oo_my(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // Borrowed throughout (see cmd_oo_object).
    let typed = args[0].as_str();
    // Dispatcher cache, `my` slot: the typed word ("my"), the method word,
    // the namespace and the stamp pin the resolution (`qualify` + the
    // `my_commands` probe) and the chain.
    let ctx = if args.len() >= 2 {
        match interp.oo.active.last().and_then(|act| {
            if act.frame_depth + 1 == interp.frames.len() {
                act.chain.get(act.index).map(|e| e.owner)
            } else {
                None
            }
        }) {
            Some(Owner::Object) => {
                // ctx 推导需要 key——延迟到 key 解析后再定；此处先按
                // None 探缓存（跨对象 my 调用罕见，miss 落全链）。
                my_cache_hit(interp, &args[0], &args[1], 0).map(|i| {
                    let c = interp.oo.caches.my_slots[i].as_ref().unwrap();
                    (c.key, c.method_id, Rc::clone(&c.chain), c.ctx)
                })
            }
            Some(Owner::Class(cid)) => {
                let cid_now = cid;
                my_cache_hit(interp, &args[0], &args[1], cid_now).map(|i| {
                    let c = interp.oo.caches.my_slots[i].as_ref().unwrap();
                    (c.key, c.method_id, Rc::clone(&c.chain), c.ctx)
                })
            }
            None => None,
        }
    } else {
        None
    };
    if let Some((key_id, method_id, chain, cctx)) = ctx {
        // 缓存语境 id → owner（invoke_method 填充律：对象语境 id ==
        // 目标对象键 id，类语境为声明类 id）。
        let cowner = match cctx {
            0 => None,
            id if id == key_id => Some(Owner::Object),
            id => Some(Owner::Class(id)),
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
            true,
            cowner,
            2,
            false,
        );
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
    let cmd_key = qualify(lookup_ns(interp).as_str(), typed);
    let key: String = if let Some(k) = interp.oo.my_commands.get(&cmd_key) {
        k.clone()
    } else if let Some(k) = interp.oo.resolve_virtual_my_owner(&cmd_key) {
        k.to_string()
    } else if let Some(k) = interp.oo.my_commands.get(typed) {
        k.clone()
    } else if let Some(k) = interp
        .oo
        .my_commands
        .get(&format!("::{}", typed.trim_start_matches("::")))
    {
        // Renamed `my` (`rename objNs::my ::objmy`) is invoked from the
        // object's namespace, so the current-ns qualification misses.
        k.clone()
    } else {
        return Err(Error::invalid_command(typed));
    };
    if args.len() < 2 {
        // FORCE_UNKNOWN（objc<2 臂）：unknown 链（用户 unknown 无参被
        // 调 / 核心 unknown wrong-args——oracle `my` 钉形）。
        return invoke_unknown_chain(interp, &key, typed, true, my_call_ctx(interp, &key), 1);
    }
    let method = args[1].as_str();
    let ctx = my_call_ctx(interp, &key);
    invoke_method(
        interp,
        &key,
        method,
        &args[1],
        &args[2..],
        typed,
        &args[0],
        true,
        ctx,
    )
}

/// 9.1 `::oo::ObjN::myclass methodName ?arg ...?` — 面向当前对象所属类的
/// 私有派发（含其 delegate 上的 `classmethod` 与私有类方法）。
pub(super) extern "Rust" fn cmd_oo_myclass(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let typed = args[0].as_str();
    if args.len() >= 2 {
        // myclass 的语境 = 当前方法帧 owner（同 my；类方法私有面）。
        let ctx_id = match interp.oo.active.last().and_then(|act| {
            if act.frame_depth + 1 == interp.frames.len() {
                act.chain.get(act.index).map(|e| e.owner)
            } else {
                None
            }
        }) {
            Some(Owner::Class(cid)) => cid,
            _ => 0,
        };
        if let Some(i) = my_cache_hit(interp, &args[0], &args[1], ctx_id) {
            let (key_id, method_id, chain) = {
                let c = interp.oo.caches.my_slots[i].as_ref().unwrap();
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
                true,
                my_call_ctx(interp, &interp.oo.name_of(key_id)),
                2,
                false,
            );
        }
    }
    let cmd_key = qualify(lookup_ns(interp).as_str(), typed);
    let qualified_typed = format!("::{}", typed.trim_start_matches("::"));
    let owner: String = if let Some(k) = interp.oo.myclass_commands.get(&cmd_key) {
        k.clone()
    } else if let Some(k) = interp.oo.myclass_commands.get(typed) {
        k.clone()
    } else if let Some(k) = interp.oo.myclass_commands.get(&qualified_typed) {
        k.clone()
    } else if let Some(k) = interp.oo.resolve_virtual_myclass_owner(&cmd_key) {
        k.to_string()
    } else {
        return Err(Error::invalid_command(typed));
    };
    let owner = owner.as_str();
    if args.len() < 2 {
        return Err(Error::wrong_args_with_usage(
            typed,
            2,
            args.len(),
            "methodName ?arg ...?",
        ));
    }
    let class_id = interp
        .oo
        .obj_get(owner)
        .map(|o| o.class)
        .ok_or_else(|| Error::invalid_command(typed))?;
    let method = args[1].as_str();
    with_oo_name(interp, class_id, |interp, class_key| {
        invoke_method(
            interp,
            class_key,
            method,
            &args[1],
            &args[2..],
            typed,
            &args[0],
            true,
            my_call_ctx(interp, class_key),
        )
    })
}

pub(super) const SELF_SUBCMDS: &[&str] = &[
    "call",
    "caller",
    "class",
    "filter",
    "method",
    "namespace",
    "next",
    "object",
    "target",
];

pub(super) fn resolve_sub<'a>(word: &str, list: &[&'a str]) -> Option<&'a str> {
    for item in list {
        if *item == word {
            return Some(item);
        }
    }
    let mut hits: Vec<&'a str> = list
        .iter()
        .filter(|i| i.starts_with(word))
        .copied()
        .collect();
    if hits.len() == 1 {
        return hits.pop();
    }
    None
}

pub(super) fn chain_desc(interp: &Interp, entry: &ChainEntry, unknown_chain: bool) -> Value {
    // TclOORenderCallChain 的 owner 词：declaringClassPtr 的对象名，实例
    // 自有实现 = "object"（oo-call-3.1 钉形 `{method x object method}`；
    // 原空串形为 descriptor-only 面 `info object call` 的旧近似）。
    let owner = match entry.owner {
        Owner::Object => "object",
        Owner::Class(cid) => interp.oo.name_of(cid),
    };
    // 首词（TclOORenderCallChain 的 kind 判序）：filter 段条目 = "filter"；
    // OO_UNKNOWN 链（链级旗标，非条目级）全条目 = "unknown"；真私有 =
    // "private"（TIP 500 oo-39.11 钉形）；其余 = "method"。
    let kind_word = if entry.is_filter {
        "filter"
    } else if unknown_chain {
        "unknown"
    } else if entry.def.private {
        "private"
    } else {
        "method"
    };
    // 末词 = 实现类型名（mPtr->type2Ptr->name）：method 体/forward =
    // "method"，核心方法 = `core method: "…"`,槽访问器 = `core method:
    // … Getter|Setter|Resolver`（与 `info object call` 描述符单源）。
    Value::from_list(&[
        Value::from_str(kind_word),
        Value::from_str(&entry.name),
        Value::from_str(owner),
        Value::from_str(&super::info::call_entry_detail(interp, &entry.def)),
    ])
}

pub(super) extern "Rust" fn cmd_oo_self(interp: &mut Interp, args: &[Value]) -> Result<Value> {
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
            "self",
            2,
            args.len(),
            "subcommand",
        ));
    }
    let sub = match resolve_sub(word, SELF_SUBCMDS) {
        Some(s) => s,
        None => {
            return Err(Error::runtime(
                format!(
                    "bad subcommand \"{}\": must be {}",
                    word,
                    render_or_list_oxford(
                        &SELF_SUBCMDS
                            .iter()
                            .map(|s| s.to_string())
                            .collect::<Vec<_>>()
                    )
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
    // 当前链条目自身的方法名（filter 段 = filter 名；tclOO 的
    // methodPtr 按条目切换——self method 不随 target 名）。
    let entry_name = act
        .chain
        .get(act.index)
        .map(|e| e.name.as_str())
        .unwrap_or(method_name);
    match sub {
        "object" => Ok(Value::from_str(obj_name)),
        "class" => {
            // tclOOBasic.c SELF_CLASS（oo-13.4 机制映射）：当前调用链
            // 条目（CurrentlyInvoked）的**声明类**，不是对象此刻的类
            // （方法执行中途改类，self class 不随动）；对象自有方法
            // （declaringClassPtr == NULL）→ "method not defined by a
            // class"（TCL OO UNMATCHED_CONTEXT）。
            match act.chain.get(act.index).map(|e| e.owner) {
                Some(Owner::Class(cid)) => Ok(Value::from_str(interp.oo.name_of(cid))),
                Some(Owner::Object) => {
                    crate::interp::commands::list::set_error_code(
                        interp,
                        ec::TCL_OO_UNMATCHED_CONTEXT,
                    );
                    Err(Error::Msg("method not defined by a class".to_string()))
                }
                None => Ok(Value::from_str(&object_class_of(interp, obj_name))),
            }
        }
        "namespace" => Ok(Value::from_str(object_ns_of(interp, obj_name))),
        "method" => Ok(Value::from_str(entry_name)),
        "call" => {
            // tclsh 形状（D-43⑥ 深链实测）：{全链描述符列表 当前索引}
            // ——描述符覆盖整条调用链（B 的链含 A 的条目）。unknown 回退
            // 链以链级旗标渲染（OO_UNKNOWN_METHOD 面，oo-call-3.x）。
            let unknown_chain = act.unknown_chain;
            let descs: Vec<Value> = act
                .chain
                .iter()
                .map(|e| chain_desc(interp, e, unknown_chain))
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
                items.push(Value::from_str(&e.name));
            }
            Ok(Value::from_list(&items))
        }
        // self filter / self target（tclOOBasic.c SELF_FILTER/SELF_TARGET
        // 机制映射，oo-14.7 面）：当前链条目 isFilter 位判语境；filter =
        // {声明者名, "class"|"object", filter 名}；target = 自当前位向
        // 后扫首个非 filter 条目 {声明类, 方法名}（全非 filter = panic
        // 面——rtcl 以错误落地）。
        "filter" => {
            let e = act
                .chain
                .get(act.index)
                .ok_or_else(|| Error::Msg("not inside a filtering context".to_string()))?;
            if !e.is_filter {
                return Err(Error::Msg("not inside a filtering context".to_string()));
            }
            let (dname, dtype) = match e
                .filter_declarer
                .and_then(|id| interp.oo.obj_get(interp.oo.name_of(id)))
            {
                Some(_) => (
                    e.filter_declarer
                        .map(|id| interp.oo.name_of(id).to_string())
                        .unwrap_or_default(),
                    "class",
                ),
                None => (obj_name.to_string(), "object"),
            };
            Ok(Value::from_list(&[
                Value::from_str(&dname),
                Value::from_str(dtype),
                Value::from_str(entry_name),
            ]))
        }
        "target" => {
            let e = act
                .chain
                .get(act.index)
                .ok_or_else(|| Error::Msg("not inside a filtering context".to_string()))?;
            if !e.is_filter {
                return Err(Error::Msg("not inside a filtering context".to_string()));
            }
            let t = act.chain[act.index..]
                .iter()
                .find(|e| !e.is_filter)
                .ok_or_else(|| Error::Msg("not inside a filtering context".to_string()))?;
            let owner = match t.owner {
                Owner::Object => String::new(),
                Owner::Class(cid) => interp.oo.name_of(cid).to_string(),
            };
            Ok(Value::from_list(&[
                Value::from_str(&owner),
                Value::from_str(&t.name),
            ]))
        }
        "caller" => Err(Error::Msg("caller is not an object".to_string())),
        _ => Err(Error::invalid_command("self")),
    }
}

pub(super) fn object_class_of(interp: &Interp, key: &str) -> String {
    interp
        .oo
        .obj_get(key)
        .map(|o| interp.oo.name_of(o.class).to_string())
        .unwrap_or_default()
}

pub(super) extern "Rust" fn cmd_oo_next(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let act = match top_active(interp) {
        Some(a) => a,
        None => return Err(context_required(interp, "next")),
    };
    let next_index = act.index + 1;
    if act.chain_invalid || next_index >= act.chain.len() {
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
    // TclOONextObjCmd runs the next implementation in the caller's frame
    // context (`varFramePtr = framePtr->callerVarPtr`), so namespace-
    // relative operations such as builtin create resolve names in the
    // caller's namespace (ooUtil-1.3).
    let saved_ns = interp.current_namespace;
    if let Some(cn) = interp.frames.get(act.frame_depth).and_then(|f| f.call_ns) {
        interp.current_namespace = cn;
    }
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
        act.private_view,
        act.ctx,
        1,
        false,
    );
    interp.current_namespace = saved_ns;
    // D-3：next 目标的**分派/绑定失败**（无下一实现、目标 arity 错）
    // 只留 INNER=tclooNext（CALL 条目由外层日志事件按帧追加）；
    // 目标方法体出错则 INNER 已由体内事件给出，不动。
    if let Err(e) = &r {
        if interp.err_is_error(e) && !interp.error_state.stack.call_body() {
            set_tcloo_next_inner(interp);
        }
    }
    r
}

/// `::oo::Helpers::nextto className ?arg ...?` — tclOOBasic.c `TclOONextToObjCmd`
/// (1403-1484) 单源实现：
/// 1. 先验调用语境（`context_required`，`TCL OO CONTEXT_REQUIRED`）；
/// 2. `objc < 2` 报 `nextto class ?arg...?`（`TCL WRONGARGS`）；
/// 3. 目标经 `TclOOGetClassFromObj` 解析：非对象 → `does not refer to an object`
///    （`TCL LOOKUP OBJECT`），非类对象 → `"<typed>" is not a class`（`TCL LOOKUP CLASS`）；
/// 4. 在调用链 `act.index+1..` 中跳过 filter 查找 `Owner::Class(target_id)`，命中则
///    以 `args[2..]`、level0 = `args`、usage 头 = `<cmd> <class>`（skip=2）派发；
/// 5. 未命中则回扫 `..=act.index` 区分 `not reachable from here`
///    （`TCL OO CLASS_NOT_REACHABLE`）与 `has no non-filter implementation`
///    （`TCL OO CLASS_NOT_THERE`）。
pub(super) extern "Rust" fn cmd_oo_nextto(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let act = match top_active(interp) {
        Some(a) => a,
        None => return Err(context_required(interp, args[0].as_str())),
    };
    if args.len() < 2 {
        return Err(Error::wrong_args_with_usage(
            args[0].as_str(),
            2,
            args.len(),
            "class ?arg...?",
        ));
    }
    let typed = args[1].as_str();
    let target_id = match resolve_object_key_id(interp, typed) {
        Some(id) => id,
        None => {
            crate::interp::commands::list::set_error_code(
                interp,
                &ec::lookup_object(&crate::value::tcl_quote(typed)),
            );
            return Err(Error::Msg(format!("{typed} does not refer to an object")));
        }
    };
    if !interp
        .oo
        .objects
        .get(&target_id)
        .is_some_and(|o| o.is_class())
    {
        crate::interp::commands::list::set_error_code(
            interp,
            &ec::lookup_class(&crate::value::tcl_quote(typed)),
        );
        return Err(Error::Msg(format!("\"{typed}\" is not a class")));
    }
    let start = act.index + 1;
    let hit = act.chain[start..]
        .iter()
        .position(|e| !e.is_filter && e.owner == Owner::Class(target_id))
        .map(|p| start + p);
    let next_index = match hit {
        Some(i) => i,
        None => {
            let method_type = match interp.oo.name_of(act.method) {
                "destructor" => "destructor",
                "constructor" => "constructor",
                _ => "method",
            };
            let earlier = act.chain[..=act.index]
                .iter()
                .any(|e| !e.is_filter && e.owner == Owner::Class(target_id));
            if earlier {
                crate::interp::commands::list::set_error_code(
                    interp,
                    ec::TCL_OO_CLASS_NOT_REACHABLE,
                );
                return Err(Error::Msg(format!(
                    "{method_type} implementation by \"{typed}\" not reachable from here"
                )));
            }
            crate::interp::commands::list::set_error_code(interp, ec::TCL_OO_CLASS_NOT_THERE);
            return Err(Error::Msg(format!(
                "{method_type} has no non-filter implementation by \"{typed}\""
            )));
        }
    };
    let call_args: Vec<Value> = args[2..].to_vec();
    interp.frame_level0_args = Some(args.to_vec());
    interp.frame_next_call = true;
    let typed_head = format!(
        "{} {}",
        crate::value::tcl_quote(args[0].as_str()),
        crate::value::tcl_quote(typed)
    );
    let saved_ns = interp.current_namespace;
    if let Some(cn) = interp.frames.get(act.frame_depth).and_then(|f| f.call_ns) {
        interp.current_namespace = cn;
    }
    let r = exec_chain_entry(
        interp,
        act.obj,
        act.method,
        next_index,
        &act.chain,
        &call_args,
        &typed_head,
        &Value::from_str(&typed_head),
        false,
        act.private_view,
        act.ctx,
        2,
        false,
    );
    interp.current_namespace = saved_ns;
    if let Err(e) = &r {
        if interp.err_is_error(e) && !interp.error_state.stack.call_body() {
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
pub(super) fn context_required(interp: &mut Interp, cmd: &str) -> Error {
    crate::interp::commands::list::set_error_code(interp, ec::TCL_OO_CONTEXT_REQUIRED);
    Error::Msg(format!("{cmd} may only be called from inside a method"))
}

/// next 自身分派失败时的 INNER（tclsh 的内部命令名，实测原样单词）。
pub(super) fn set_tcloo_next_inner(interp: &mut Interp) {
    interp
        .error_state
        .stack
        .set_pending_inner(Some("tclooNext".to_string()));
    interp.error_state.stack.set_call_body(false);
}
