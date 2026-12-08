//! Procedure call and tail-call optimisation for [`Interp`].

use std::borrow::Cow;

use super::{CallFrame, Interp, ProcDef, UpvarMap};
use super::util::rfind_ns_sep;
use crate::error::{Error, Result};
use crate::value::Value;

use crate::interp::varmap::FxHashedMap as HashMap;

use super::Rc;

impl Interp {
    /// Call a user-defined procedure.
    ///
    /// `ns_override` pins the frame's namespace for `apply {p b ::ns}`
    /// (the lambda runs in `::ns` regardless of its synthetic name).
    pub(crate) fn call_proc(&mut self, proc_def: &ProcDef, args: &[Value], proc_name: &str, ns_override: Option<&str>) -> Result<Value> {

        // Apply's one-shot `info level 0` word (consumed even when the
        // arity check fails, so it can't leak into a later call).
        // Same guard as the tailcall marker: `take()` on the (24-byte)
        // Option is a full replace; `apply` frames are the only ones that
        // ever arm it.
        let level0_override = if self.frame_level0_args.is_some() {
            self.frame_level0_args.take()
        } else {
            None
        };
        // objc=0 特殊帧（tclsh 析构器）：info level 0 空、不记 CALL。
        let level0_special = std::mem::take(&mut self.frame_level0_empty);
        // The OO dispatcher's one-shot variable links (consumed here for
        // the same leak reason; installed at frame setup below).
        let prelink = self.frame_prelink.take();
        let mut prelink_done = prelink.is_none();
        // 9.1 边界（C39）：完成层数 998 @limit 1000——== 也要拒。
        // §3.5（步骤 6e 树删除后）：调用深度与求值嵌套合一记账——
        // tclsh 的 recursionlimit 是单一层数（proc 帧 + eval 层共享）。
        if !self.no_limit_dbg && self.call_depth + self.eval_depth > self.max_call_depth {
            return Err(Error::recursion_limit());
        }
        self.stack_guard()?;
        // The def's params/body/compiled are read through a reference for
        // the whole call; only a tail-call rebind needs an owned def (the
        // loop's `tc_def`) — the three per-call Rc clones are gone.
        let mut tc_def: Option<Rc<ProcDef>> = None;
        // The invocation's words: borrowed from the caller's slice for the
        // whole call (zero-copy binding — the common case never rebinds),
        // materialised into an owned vector only by a tail-call target,
        // which then serves every later iteration.
        let mut owned_args: Option<Vec<Value>> = None;
        // Static variables ride the def's shared map: the common (empty)
        // case is one refcount bump, not a map clone per call; write-backs
        // COW via `Rc::make_mut`.
// perf-lint:expect(PERF006, reason = "proc statics store — make_mut write-back requires String keys")
        let mut current_statics: Rc<HashMap<String, Value>> = Rc::clone(&proc_def.statics);
        // Borrowed until a tail-call rebind owns its target's name: plain
        // global proc calls pay no per-call String for the frame name.
        let mut current_proc_name = Cow::Borrowed(proc_name);
        let mut ns_override = ns_override;

        // `next` 调起的帧：usage 词 "next"、合成方法名参数不进 usage
        // （tclsh：`wrong # args: should be "next x"`）。只认 OO 方法帧
        // （Forward 等中转的 proc 调用不吃这个旗标）。
        let want_next = std::mem::take(&mut self.frame_next_call);
        let next_frame = want_next
            && self
                .oo
                .active
                .last()
                .map(|a| a.frame_depth == self.frames.len())
                .unwrap_or(false);
        // 本帧体是否已开始执行——`next` 用它区分"目标方法体出错"
        // （正常 INNER）与"next 自身分派失败"（INNER=tclooNext）。
        let mut body_entered = false;
        // tailcall 状态：重绑过目标（INNER 用目标调用词）与目标为内置
        // （错误在目标分派期，记 INNER 目标词）。
        let mut tailcall_rebound = false;
        // A `tailcall` to anything but a proc, waiting for the frame to
        // go: the namespace its command is looked up in, and the words.
// perf-lint:expect(PERF001, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
        let mut tailcall_deferred: Option<(perf_guard::SymId, Vec<Value>)> = None;

        // Execution traces (tclsh 8.6.17): `enter` fires before the frame
        // exists and its callback's error REPLACES this invocation
        // (trace-40.1); `leave` fires after the frame is gone.  The
        // resolved key doubles as this frame's enterstep context (the
        // body's commands resolve their enterstep traces through it).
        // The context is only READ while execution traces exist
        // (`exec_step_begin`'s first check), so the untraced path — every
        // proc call in a normal session — skips the resolve (a multi-probe
        // + format! walk) and the push/pop entirely.  tclsh agrees: traces
        // (enterstep, leave) registered on a proc that is ALREADY running
        // do not instrument that invocation (probed 8.6.17: no enterstep,
        // no leave output; rtcl's former eager context fired them — a
        // divergence this fixes).
        // 帧重优化批：trace 在席的 enterstep 装配（resolve+from_list+
        // push）拆出驻留链（[`Self::proc_trace_enter`]）——无 trace 的
        // 常规调用每层只留一个判空位。
        let traced_entry = !self.exec_traces.is_empty();
        let leave_ctx = if traced_entry {
            Some(self.proc_trace_enter(proc_name, args)?)
        } else {
            None
        };

        self.call_depth += 1;

        // A proc executes in the namespace where it was defined (the
        // qualifiers of its registered name), not the caller's namespace.
        let prev_namespace = self.current_namespace.clone();

        // Push a new call frame (a recycled one when the pool has one —
        // the maps keep their allocation and capacity).  INVARIANT (frame
        // pool): every pooled frame is fully cleared — all Vecs empty,
        // `has_aliased` false, `slot_table`/`tailcall` None, `level0`
        // empty.  Both push sites (the call_proc epilogue below and
        // `jit_frame_epilogue_pop`) clear before pushing, and the
        // coroutine paths drain frames into the record (dropped, never
        // pooled), so the pop path skips the clears the old code repeated
        // here — a double clear per call.
        let mut frame = match self.frame_pool.pop() {
            Some(f) => f,
            None => Box::new(CallFrame {
                // D1 步骤 2：帧变量表（TableId::Frame(帧栈下标) 身份）。
                vt: super::vararena::VarTable::new_frame(self.frames.len() as u32),
                locals_order: Vec::new(),
                consts: None,
                upvars: UpvarMap::default(),
                ns: None,
                call_ns: None,
                local_procs: Vec::new(),
                deferred_scripts: Vec::new(),
                // Small head-room: a fresh frame is created per call once
                // the pool is exhausted (deep recursion), and the slot
                // fill would otherwise realloc on its first resize.
                slots: Vec::with_capacity(8),
                slot_aliased: Vec::new(),
                has_aliased: false,
                link_keys: Vec::new(),
                slot_table: None,
                compiled: None,
                tailcall: None,
                level0: Vec::new(),
                ns_depth: 0,
                proc_name: None,
                call_line: 0,
                unit_file: None,
                unit_base: 0,
                lambda_term: None,
                is_ns_frame: false,
                call_src: None,
                call_span: rtcl_parser::SrcSpan { start: 0, end: 0 },
            }),
        };
        // `frame.ns`/`frame.call_ns` are *retained* across the pool
        // round-trip (not reset here, not cleared at the epilogue): the
        // assignments below are identity-checked, so a hot proc in one
        // namespace pays neither a drop nor a clone per call.  The frame
        // is only read after the definition namespace is (re)established.
        // SymId 值等 + Copy：身份检查写化简为普通赋值（interned 语义下
        // 同名同 id，ptr_eq 舞蹈不再需要）。
        frame.call_ns = Some(prev_namespace);
        // X15/info-frame：帧的 proc 名（named proc 有——apply/顶层 None）。
        frame.proc_name = Some(proc_name.to_string());
        // X15/info-frame：帧单元 provenance（oracle `file`/`type source`/
        // `lambda` 键）——ProcDef 定义点捕获（cmd_proc/cmd_apply 定义字
        // 面量时锚定；运行时构造体 = None/0 = `type proc` 体相对，UV
        // 钉形）。Rc 克隆 = 指针跳。
        frame.unit_file = proc_def.src_file.clone();
        frame.unit_base = proc_def.body_base;
        frame.lambda_term = proc_def.lambda_term.clone();
        // X15：调用点行快照（cur_cmd_line_abs = 单元绝对行——site
        // line_rel 是单命令内相对，直用会恒 1）。此刻仍是调用方命令。
        frame.call_line = self.cur_cmd_line_abs.max(self.cur_cmd_line);
        // X15/info-frame cmd 律：分派现场原文快照（Rc+span——零分配；
        // -N cmd = 悬挂帧上一帧的本字段切片）。
        frame.call_src = Some(Rc::clone(&self.cur_source));
        frame.call_span = self.cur_cmd_text;
        frame.ns_depth = self.ns_level0.len();
        self.frames.push(frame);
        // D1 步骤 2：帧表身份随栈位刷新（池化帧可换深度复用）。
        let frame_idx = self.frames.len() - 1;
        self.frames[frame_idx].bind_var_table(frame_idx);

        // First pass through the tail-call loop: the frame came off the
        // pool (or fresh) fully cleared per the invariant above, so the
        // per-iteration reset clears only run from a tail-call rebind on.
        let mut first_iter = true;
        let final_result = loop {
            let first = first_iter;
            first_iter = false;
            // The def this iteration runs: the called one, or a tail-call
            // target's (owned by `tc_def`).
            let def: &ProcDef = tc_def.as_deref().unwrap_or(proc_def);
            // ── E2 slot-locals gate (re-checked every iteration: a tailcall
            // rebind swaps the compiled body, and the shape must follow) ──
            // The conditions are the execution gate below plus the slot
            // shape: no statics (they inject through the name-keyed store)
            // and the table's params-first seeding aligning positionally —
            // the first `params.len()` table entries must BE the params in
            // order.  Duplicate parameter names dedup in `add_local` and
            // non-candidate names (qualified/array) are skipped by the
            // seeding, both shrinking the table out of alignment (tclsh
            // rejects duplicate proc params at definition; rtcl accepts
            // them with map semantics).  When the gate fails the frame
            // stays name-keyed and the body's slot ops fall back to their
            // name paths (which is also what a mid-run degrade leaves
            // behind).
            //
            // LOAD-BEARING for the OO prelink slots: the `slot_table`
            // installed here is the SAME compiled unit the OO memo
            // precomputed its `PrelinkEntry::slot` indices against
            // (oo.rs builds both from one `memoised_proc_def`), so
            // `degrade_frame_link_at` may trust the index with only a
            // debug_assert on the name.  Changing what this gate accepts
            // changes that invariant.  (D3 F3: the recompile preserves the
            // locals table byte-for-byte — it is params-seeded — so the
            // prelink slot indices stay valid against a recompiled unit.)
            //
            // D3 F3：有效编译单元解析——epoch 失配的缓存体重编译（同一
            // 源文本 + 当前遮蔽面，epoch 戳对齐当前 tier1_epoch）而不是
            // 落树。`None` = 无编译体 / fallback / trace·关断在席 /
            // 重编译拒绝（理论不达）——全部落树 = 旧行为。重编译 memo
            // 见 [`Interp::stale_recompiles`]（每世代一次，非每调用）。
            let effective: Option<Rc<rtcl_parser::ByteCode>> = match &def.compiled {
                Some(code) if !code.fallback && super::vm_exec::bytecode_applicable(self) => {
                    if code.epoch == self.tier1_epoch {
                        Some(Rc::clone(code))
                    } else {
                        super::vm_exec::recompile_stale_body(self, code, &def.params, &def.body)
                    }
                }
                _ => None,
            };
            let slot_mode = match &effective {
                Some(code)
                    if current_statics.is_empty()
                        && !code.locals().is_empty()
                        && code.params_aligned == Some(def.params.len()) =>
                {
                    let table = Rc::clone(code);
                    let n = code.locals().len();
                    let frame = self.frames.last_mut().unwrap();
                    // First pass: the pooled frame's slot vectors are empty
                    // (pool invariant) — resize fills with `unset` directly.
                    // A tail-call rebind pass resets the previous target's
                    // slot state first.
                    if !first {
                        frame.slots.clear();
                    }
                    frame.slots.resize(n, Value::unset());
                    // The alias/`Global`-link side vectors build lazily:
                    // `degrade_frame_link` sizes them on first use, every
                    // reader probes with `.get(slot)` — no per-call resize
                    // of either.
                    if !first {
                        frame.slot_aliased.clear();
                        frame.link_keys.clear();
                        frame.has_aliased = false;
                    }
                    frame.slot_table = Some(Rc::clone(&table));
                    frame.compiled = Some(table);
                    true
                }
                _ => {
                    let frame = self.frames.last_mut().unwrap();
                    if !first {
                        frame.slots.clear();
                        frame.slot_aliased.clear();
                        frame.has_aliased = false;
                        frame.link_keys.clear();
                    }
                    frame.slot_table = None;
                    // frame.compiled 只服务 compiled-locals 语义面（info
                    // locals 名单/排序），与执行引擎无关——保持「有非
                    // fallback 编译体就在席」的旧口径（trace 下树走查的
                    // 帧同样要看到 compiled-locals 排序）。
                    frame.compiled = match &def.compiled {
                        Some(code) if !code.fallback => Some(Rc::clone(code)),
                        _ => None,
                    };
                    false
                }
            };

            // ── Enter the definition namespace (also on tail-call switch) ──
            // The override (apply's ::ns element) applies to the first frame
            // only; tail-call targets recompute from their own names.
            {
                let def_ns = match ns_override.take() {
                    Some(ov) => {
                        if self.syms.borrow().get(self.current_namespace) == ov {
                            self.current_namespace
                        } else if let Some(n) = self
                            .frames
                            .last()
                            .and_then(|f| f.ns)
                            .filter(|n| self.syms.borrow().get(*n) == ov)
                        {
                            n
                        } else {
                            self.syms.borrow_mut().intern(&ov)
                        }
                    }
                    None => ns_of_qualified(self, &current_proc_name),
                };
                // SymId 值等 + Copy：原「同分配即免 clone」的身份检查写
                // 化简为普通赋值（interned 同名同 id， churn 天然为零）。
                if self.current_namespace != def_ns {
                    self.current_namespace = def_ns;
                }
                let frame = self.frames.last_mut().unwrap();
                frame.ns = Some(def_ns);
                // First pass: the frame's maps are empty (pool invariant);
                // a tail-call rebind pass must empty the previous target's
                // maps before binding its own.
                if !first {
                    frame.reset_var_state();
                    frame.consts = None;
                    frame.upvars.clear();
                }
                // `info level 0` shows the invocation as dispatched: the
                // as-typed command word plus the evaluated arguments
                // (tclsh 47.1: `ns a b c` → `::ns::a b c`).  `apply`
                // overrides with `apply {<term>} <args...>`.  The words
                // are stored raw and rendered only if asked.  The buffer
                // is the frame's own (pool-carried capacity): each
                // iteration rewrites it — the override wins, otherwise
                // the binding step fills this iteration's words.
                if !first {
                    frame.level0.clear();
                }
                if let Some(l0) = &level0_override {
                    frame.level0.clone_from(l0);
                }
            }

            let has_args = def.params.last().map(|(p, _)| p.as_str()) == Some("args");

            let regular_params = if has_args {
                &def.params[..def.params.len() - 1]
            } else {
                &def.params[..]
            };

            // This iteration's invocation words: the borrowed caller
            // slice, or the tail-call target's owned vector.
            let cur: &[Value] = owned_args.as_deref().unwrap_or(args);

            // ── Arity check (Tcl: wrong # args) ────────────────────
            // Tcl binds positionally: any parameter left without an
            // argument must have a default (or be the trailing `args`).
            {
                let num_args = cur.len().saturating_sub(1);
                let mut arity_ok = has_args || num_args <= regular_params.len();
                if arity_ok {
                    for (i, (_, d)) in regular_params.iter().enumerate() {
                        if i >= num_args && d.is_none() {
                            arity_ok = false;
                            break;
                        }
                    }
                }
                if !arity_ok {
                    // tclsh stamps errorCode `TCL WRONGARGS` on proc
                    // arity errors, like builtin wrong-#-args errors.
                    super::commands::list::set_error_code(self, "TCL WRONGARGS");
                    // 帧重优化批：usage 装配（quote+push 循环+format）离
                    // 驻留链（[`Self::proc_arity_error`]）——错误面冷路径
                    // 不占热帧。
                    break Err(proc_arity_error(
                        self,
                        &current_proc_name,
                        &def.params,
                        has_args,
                        next_frame,
                        cur.len(),
                    ));
                }
            }

            // Positional binding: hoist the frame borrow — a slot-compiled
            // frame binds argument i into slot i (the table's params-first
            // seeding is the positional contract), the name-keyed frame
            // inserts into the map.
            {
                let frame = self.frames.last_mut().unwrap();
                for (i, (param, default)) in regular_params.iter().enumerate() {
                    let value = if i + 1 < cur.len() {
                        cur[i + 1].clone()
                    } else if let Some(d) = default {
                        Value::from_str(d)
                    } else {
                        Value::empty()
                    };
                    if slot_mode {
                        frame.slots[i] = value;
                    } else {
                        super::vars::frame_local_insert(frame, param.clone(), value);
                    }
                }
            }

            if has_args {
                let remaining_start = regular_params.len() + 1;
                // $args 变量必须持有一个**规范** Tcl list（tclsh 同源）：
                // 元素按 TclScanElement/TclConvertElement 规则加引号。
                // 此前的手写 join 只对含空白的词加 {}，首字符为引号或花
                // 括号的词（如行级 JSON `{"name":"x"}`）会被去引号落地，
                // 之后任何 `lassign/lindex` 式重解析都会碎裂——tclsh 的
                // `$args` 可无限往返。这里复用 Value::from_list 的序列化
                // （与 `[list]` 输出同一实现），保证 round-trip 性质。
                let remaining: Vec<Value> = if remaining_start < cur.len() {
                    cur[remaining_start..].to_vec()
                } else {
                    Vec::new()
                };
                let list_str = Value::from_list(&remaining).as_str().to_string();
                let frame = self.frames.last_mut().unwrap();
                if slot_mode {
                    // `args` is the table's last entry — index
                    // `regular_params.len()` (params seeded in order, all
                    // candidates under the slot gate).
                    // Its place in the frame's log is its slot's: the
                    // table's last parameter.  (Logged here, it came
                    // before the other parameters — `info locals` listed
                    // `args` first; tclsh has it last.)
                    frame.slots[regular_params.len()] = Value::from_str(&list_str);
                } else {
                    super::vars::frame_local_insert(frame, "args".to_string(), Value::from_str(&list_str));
                }
            }

            // Hand the invocation words to the frame for a potential
            // `info level 0` — refcount bumps into the pooled buffer, no
            // per-call Vec (the old code moved a fresh to_vec allocation
            // in here and dropped it at frame teardown).
            let frame = self.frames.last_mut().unwrap();
            if frame.level0.is_empty() && !level0_special {
                frame.level0.extend(cur.iter().cloned());
            }

            // ── OO variable prelink ─────────────────────────────────
            // The method dispatcher's `variable` declarations installed
            // here, at frame setup, instead of executing a `variable`
            // command per name per call.  Consumed once: a tail-call
            // rebind clears upvars anyway (the loop clears them every
            // iteration), matching the old prefix-inside-the-body
            // lifecycle.
            if !prelink_done {
                prelink_done = true;
                let frame_idx = self.frames.len() - 1;
                match prelink.as_ref() {
                    Some(crate::interp::FramePrelink::Cached(links)) => {
                        for entry in links.iter() {
                            let name = entry.name;
                            let (qualified, ns_part) = (entry.qualified, entry.ns_part);
                            // The definition namespace always exists (the object
                            // created it), so the parent-exists check the
                            // `variable` command performs cannot fail here.  The
                            // registration runs ONCE per memo (a flag beside the
                            // entry) instead of probing the namespace's variable
                            // set on every call; the entry is retired with the
                            // chain memo, which the object namespace's lifetime
                            // bounds.  The `(qualified, ns_part)` pair is
                            // precomputed there too (pure string math).
                            if !entry.registered.get() {
                                if let Some(info) =
                                    self.namespaces.get_mut(self.syms.borrow().get(ns_part))
                                {
                                    let qs = self.syms.borrow().get(qualified).to_string();
                                    if !info.variables.contains(qs.as_str()) {
                                        info.variables.insert(qs);
                                    }
                                }
                                entry.registered.set(true);
                            }
                            // The alias name leaves the slot model (link-only
                            // aliasing — the frame's other slots stay fast).
                            let glink = crate::interp::UpvarLink::Global(qualified);
                            self.degrade_frame_link_sym(frame_idx, name, entry.slot, &glink);
                            self.frames[frame_idx]
                                .upvars
                                .insert(name, crate::interp::UpvarLink::Global(qualified));
                        }
                    }
                    Some(crate::interp::FramePrelink::Direct { ns_id, specs }) => {
                        let ns_owned = self.oo.name_of(*ns_id).to_string();
                        let ns = ns_owned.as_str();
                        let ns_stripped = ns.strip_prefix("::").unwrap_or(ns);
                        let ns_sym = self.syms.borrow_mut().intern(ns);
                        for spec in specs.iter() {
                            let (qualified, ns_part) = {
                                let name_s = self.syms.borrow().get(spec.name).to_string();
                                if !spec.has_colons
                                    && !name_s.is_empty()
                                    && !ns_stripped.is_empty()
                                    && ns_stripped.len() + 2 + name_s.len() <= 128
                                {
                                    let mut buf = [0u8; 128];
                                    let a = ns_stripped.as_bytes();
                                    let b = name_s.as_bytes();
                                    let n1 = a.len();
                                    buf[..n1].copy_from_slice(a);
                                    buf[n1] = b':';
                                    buf[n1 + 1] = b':';
                                    buf[n1 + 2..n1 + 2 + b.len()].copy_from_slice(b);
                                    let q = core::str::from_utf8(&buf[..n1 + 2 + b.len()]).unwrap();
                                    (self.syms.borrow_mut().intern(q), ns_sym)
                                } else {
                                    let name_owned = name_s.to_string();
                                    crate::interp::commands::namespace::resolve_var_link(
                                        self,
                                        ns,
                                        &name_owned,
                                    )
                                }
                            };
                            if let Some(info) = self.namespaces.get_mut(self.syms.borrow().get(ns_part)) {
                                let qs = self.syms.borrow().get(qualified).to_string();
                                if !info.variables.contains(qs.as_str()) {
                                    info.variables.insert(qs);
                                }
                            }
                            let glink = crate::interp::UpvarLink::Global(qualified);
                            self.degrade_frame_link_sym(frame_idx, spec.name, spec.slot, &glink);
                            self.frames[frame_idx]
                                .upvars
                                .insert(spec.name, crate::interp::UpvarLink::Global(qualified));
                        }
                    }
                    None => {}
                }
            }

            // ── Inject static variables into the frame ─────────────
            for (sname, sval) in current_statics.iter() {
                super::vars::frame_local_insert(self.frames.last_mut().unwrap(), sname.clone(), sval.clone());
            }

            // ── Execute body ───────────────────────────────────────
            // A proc body's lines are body-relative (tclsh: `(procedure
            // "p" line 1)` is the body's first line) regardless of any
            // caller rebase in flight — an inlined foreach/if body leaves
            // line_offset rebased to its absolute position, and both body
            // executors (tree-walk eval, exec_bytecode's entry_offset)
            // would otherwise inherit it and mis-number the callee's
            // frames (min4: `(procedure "P" line 3)` instead of line 1).
            let saved_body_offset = self.line_offset;
            self.line_offset = 0;
            // proc 体 = 编译语境（tclsh 编译单元，体错误无文件级逐命令
            // 帧）——文件执行语境在此截止。
            let saved_file_ctx = self.in_file_script;
            self.in_file_script = false;
            body_entered = true;
            // A named proc's body compiled once at `proc` time runs
            // op-by-op here — same errors, same frames, no per-call
            // re-parse.  Everything else (non-parsing bodies, trace-
            // observed frames, `RTCL_NO_BYTECODE`, non-whitelisted ops,
            // a recompile the same-text re-parse refused) stays on the
            // tree-walk.  D3 F3: a Tier1 command shadowed since
            // compilation no longer pins here — the stale unit was
            // recompiled at the `effective` resolution above and runs
            // bytecode with the live binding surface.
            let mut result = match &effective {
                Some(code) => {
                    // M2 seam: the process-level JIT hook (if installed)
                    // gets first shot at this body; None keeps the
                    // bytecode executor.  All downstream decoding (ret /
                    // (procedure …) frames / break conversion) is shared.
                    if code.jit_skip.get() {
                        super::vm_exec::exec_bytecode(self, code)
                    } else {
                        match super::vm_exec::proc_body_executor(self, code) {
                            Some(r) => r,
                            None => super::vm_exec::exec_bytecode(self, code),
                        }
                    }
                }
                // The tree-walked body IS the proc's unit when a compiled
                // form exists but was bypassed (stale Tier1 epoch, exec
                // traces, RTCL_NO_BYTECODE, fallback ops): the unit the
                // compiler built inlines loop/if bodies and brackets, so
                // the tree-walked twin must keep the compiled-context
                // semantics through those constructs.  Bodies with NO
                // compiled form (apply lambdas, OO synthetics — and
                // non-parsing bodies) stay dispatched: in the bytecode
                // engine they run through `eval`'s fast path as plain
                // compile_units, and the two engines must agree byte-exact
                // (tclsh compiling lambda/method bodies like procs is a
                // recorded follow-up, not this change).
                _ => {
                    if def.compiled.is_some() {
                        self.next_eval_lexical = true;
                    }
                    // 树遍历回落点（诊断写点）：编译体在席但门未过
                    // （F3 后仅 trace/手动关断/fallback/重编译拒绝）。
                    crate::interp::dbgtrace::event("tf_proc", "");
                    self.eval(&def.body)
                }
            };
            self.line_offset = saved_body_offset;
            self.in_file_script = saved_file_ctx;

            // A tailcall whose completion an inner catch consumed leaves
            // the frame marker armed: it still fires at body end and
            // replaces the result (tclsh tailcall-12.3a1:
            // `catch [list tailcall foo]; tailcall` → {}).
            if !matches!(&result, Err(e) if e.is_tail_call()) {
                if let Some(frame) = self.frames.last_mut() {
                    // `is_some` guard: the bare `take()` is a full
                    // `mem::replace` of the (24-byte) Option every call —
                    // on the overwhelmingly common unarmed frame the
                    // discriminant check is all that's needed.
                    if frame.tailcall.is_some() {
                        if let Some(tc_args) = frame.tailcall.take() {
                            if !tc_args.is_empty() {
                                result = Err(Error::tail_call(tc_args));
                            }
                        }
                    }
                }
            }

            // ── Check for tail-call signal ─────────────────────────
            match result {
                Err(e) if e.is_tail_call() => {
                    // Write back statics before switching to tail-call target
                    // 帧重优化批：回写装配（keys collect + 逐名读帧）离驻
                    // 留链（[`Self::statics_writeback`]）——tailcall 冷路
                    // 径，热帧只留判空。
                    statics_writeback(self, &mut current_statics, current_proc_name.as_ref());
                    let tc_args = match self.frames.last_mut().unwrap().tailcall.take() {
                        Some(a) => a,
                        None => e.into_tail_call_args().unwrap(),
                    };
                    if tc_args.is_empty() {
                        // `tailcall` with no command: the frame yields the
                        // empty completion value.
                        break Ok(Value::empty());
                    }
                    let cmd_name = tc_args[0].clone();
                    // Resolve the target like any invocation at this
                    // point — in the namespace the tailcall runs in
                    // (`tailcall p` inside `namespace eval a` reaches
                    // `a::p`; the bare key lookup used below only ever saw
                    // the global `p`).
                    let tailcall_proc = tailcall_proc_target(self, &cmd_name);
                    let target_key = tailcall_proc
                        .as_ref()
                        .map(|(_, k)| k.clone())
                        .or_else(|| {
                            super::commands::proc::resolve_command_key(self, &cmd_name)
                        });
                    if let Some((new_proc, key)) = tailcall_proc {
                        // Tail-call to another proc — reuse the frame (no depth increase)
                        current_statics = Rc::clone(&new_proc.statics);
                        tc_def = Some(new_proc);
                        current_proc_name = Cow::Owned(key);
                        owned_args = Some(tc_args.into_iter().map(|s| Value::from_str(&s)).collect());
                        // 重绑后本帧的 level0 由绑定步骤改写为目标调用
                        // 词（CALL 条目跟随）。
                        tailcall_rebound = true;
                        // The reused frame's enterstep context now names the
                        // tail-call target (corpus-free: no extra enter/leave
                        // fires for the switched-to command).  Only a traced
                        // entry pushed one — without the guard this would
                        // clobber the CALLER's context.
                        if traced_entry {
                            let new_key = target_key
                                .clone()
                                .unwrap_or_else(|| cmd_name.clone());
                            if let Some(top) = self.exec_step_stack.last_mut() {
                                *top = new_key;
                            }
                        }
                        // 重绑后的迭代：体尚未执行（目标若在绑定/分派期
                        // 失败，本帧不算"体已执行"）。
                        body_entered = false;
                        continue;
                    } else {
                        // Not a proc — a built-in, an ensemble, an alias,
                        // or nothing that exists.  tclsh replaces this
                        // frame with that call (TclNRTailcallEval): the
                        // command is looked up in the namespace the
                        // tailcall ran in, and the words run as written in
                        // the caller's scope once the frame is gone —
                        // dispatched after the epilogue below.  (`tailcall
                        // set g 1` used to run `set` while the frame still
                        // stood, writing a local that died with it.)
                        let tc_values: Vec<Value> =
                            tc_args.iter().map(|s| Value::from_str(s)).collect();
                        tailcall_deferred = Some((self.current_namespace, tc_values));
                        break Ok(Value::empty());
                    }
                }
                other => break other,
            }
        };

        // A break/continue that escaped the body had no enclosing loop to
        // stop it: tclsh converts it to an error at the proc boundary
        // (proc-old-5.14/5.15) — a caller's loop never sees it.  The
        // conversion happens where the loop instructions are absent, so no
        // command position is logged for it: errorInfo starts with the bare
        // message and the `(procedure "p" line 1)` frame reports line 1
        // (the interp's error line stays at its reset value), with
        // errorCode `TCL RESULT UNEXPECTED`.
        // Coroutine suspension: freeze without epilogue (deferred
        // scripts, statics write-back and the frame pop all belong to a
        // completion the coroutine hasn't reached yet).
        if matches!(&final_result, Err(e) if e.is_suspend()) {
            return final_result;
        }
        let final_result = match final_result {
            Err(e) if e.is_break() || e.is_continue() => {
                let msg = if e.is_break() {
                    "invoked \"break\" outside of a loop"
                } else {
                    "invoked \"continue\" outside of a loop"
                };
                self.err_info = Some(msg.to_string());
                self.err_fresh = false;
                self.err_line = 1;
                super::commands::list::set_error_code(self, "TCL RESULT UNEXPECTED");
                Err(Error::Msg(msg.to_string()))
            }
            other => other,
        };

        // `(procedure "name" line N)` frame when the body errored — the
        // line is the erroring command's line within the body, recorded by
        // the body's script harness.  Lambda bodies (apply) get the
        // `(lambda term ...)` tag from cmd_apply instead.  OO 方法/构造
        // 器/析构器帧用 tclsh 的 `(class "::K" method "m" line N)` 形状
        // （D-43 errorInfo 族，2026-11-05 实测钉形）。
        if let Err(e) = &final_result {
            let is_err = self.err_is_error(e);
            if is_err {
                // D-3 -errorstack：CALL/UP 条目由每次**错误日志事件**
                // （err_harness_frame）按当前活动帧追加，proc 出口不再
                // 手推（tclsh 的 CALL 是 framePtr 的 objv，不是出口
                // 点）。这里只处理 tailcall 目标绑定失败的 INNER 形
                // （按词分派的目标自身的 INNER 由 log_tailcalled 记）。
                if !body_entered && tailcall_rebound {
                    // tailcall 目标绑定失败：INNER = 目标调用词（无
                    // invokeStk1 词缀；tclsh 实测 `{f 9}`）。
                    self.err_pending_inner = Some(
                        Value::from_list(owned_args.as_deref().unwrap_or(args))
                            .as_str()
                            .to_string(),
                    );
                }
                // 原始入口的绑定失败（arity 错）：外层 harness 记
                // `invokeStk1 <源片段>`（tclsh 同）。
            }
            if is_err && current_proc_name != "apply lambdaExpr" {
                // (procedure "name") 的 name = **调用词**（tclsh
                // TclNRInterpProcCore(interp, objv[0], …, MakeProcError)：
                // objv[0] 是分派词原文——`n1::show` 报 n1::show、ns 内裸名
                // 调用报 show（namespace_uplevel 钉形）；rtcl 的注册键是
                // 规范全名，帧上 level0[0] 才是调用词。lambda 帧的
                // (lambda term …) 标签由 cmd_apply 出。
                let tag = super::commands::oo::oo_method_exit_tag(self)
                    .unwrap_or_else(|| {
                        let invoked = self
                            .frames
                            .last()
                            .and_then(|f| f.level0.first())
                            .map(|v| v.as_str().to_string())
                            .unwrap_or_else(|| current_proc_name.to_string());
                        format!("procedure \"{}\"", invoked)
                    });
                self.err_exit_frame(&tag);
            }
        }
        // OO 调用边界的 CALL 判据：错误来自体执行才记（分派/绑定期
        // 失败不记——tclsh 只留 INNER）。每次出口都写，防陈旧。
        self.err_call_body = body_entered
            && matches!(&final_result, Err(e) if self.err_is_error(e));

        // Write back static variables to the proc definition
        // 帧重优化批：回写装配离驻留链（帧出口同款 helpers——判空后的
        // keys collect + 逐名读帧不占热帧）。
        if !current_statics.is_empty() {
            statics_writeback_epilogue(self, &current_statics, current_proc_name.as_ref());
        }

        // Execute deferred scripts (from `defer` command) in reverse order
        if let Some(frame) = self.frames.last() {
            let scripts: Vec<String> = frame.deferred_scripts.clone();
            for script in scripts.iter().rev() {
                let _ = self.eval_isolated(script);
            }
        }

        // Clean up local procs (created by `local` command)
        if let Some(frame) = self.frames.last() {
            let procs_to_delete: Vec<String> = frame.local_procs.clone();
            for name in &procs_to_delete {
                super::vm_exec::note_tier1_mutation(self, name);
                if let Some(def) = self.cmd.procs.remove(name) {
                    self.purge_proc_artifacts(&def);
                }
                self.cmd.commands.remove(name);
                self.aliases.remove(name);
                self.note_delete_command(name);
            }
            if !procs_to_delete.is_empty() {
                self.note_cmd_mutation();
            }
        }

        // Frame teardown (tclsh): the proc's locals die with the frame —
        // on any completion, error unwinds included — and `unset` traces
        // registered on them fire then, after the values are gone
        // (proc-old-5.16: the trace fires while the body's error is
        // propagating out, and a trace error stays a background error that
        // leaves the in-flight errorInfo untouched).  Whole-array traces
        // fire once for the array; element-only registrations do not.
        // D1 步骤 4：trace 挂帧 vt 的 Var 上——快照（摘出 TraceSet）先
        // 于 reset_var_state（整表清空），火从快照触发；触发序 = vt 插
        // 入序（旧形为字符串表 HashMap 迭代序——未钉路径，随机序本就
        // 无语义）。
        if self.n_trace_hosts != 0 {
            let fi = self.frames.len() - 1;
            let traced: Vec<(String, String, Box<super::vararena::TraceSet>)> = {
                let frame = self.frames.last_mut().expect("teardown frame");
// perf-lint:expect(PERF001, reason = "teardown sweep name list — per-call teardown path, names are var identities (阶段 4 候选)")
// perf-lint:expect(PERF004, reason = "shared compiled ByteCode identity across cache entries — Rc sharing is the design (O(1) clone + ptr_eq memo)")
                let keys: Vec<Rc<str>> = frame
                    .vt
                    .order_entries()
                    .filter(|(_, v)| v.traces.is_some())
                    .map(|(k, _)| Rc::from(k))
                    .collect();
                let mut out = Vec::new();
                for k in keys {
                    if let Some(v) = frame.vt.get_mut(k.as_ref()) {
                        if let Some(t) = v.traces.take() {
// perf-lint:expect(PERF012, reason = "result-list element construction — the per-item allocation IS the output value, not loop waste")
                            out.push((k.to_string(), format!("F{}:{}", fi, k), t));
                        }
                    }
                }
                // 摘出即宿主消亡（含 lingering 空集）——宿主计数对账。
                self.n_trace_hosts -= out.len();
                out
            };
            if !traced.is_empty() {
                if let Some(frame) = self.frames.last_mut() {
                    frame.reset_var_state();
                    frame.consts = None;
                }
                // Trace callbacks must not disturb the error (if any) that is
                // unwinding through this frame.
                let saved_info = self.err_info.take();
                let saved_fresh = std::mem::take(&mut self.err_fresh);
                let saved_raised = std::mem::take(&mut self.err_code_raised);
                let saved_pending = self.err_pending_top.take();
                let saved_chain = std::mem::take(&mut self.err_pending_chain);
                for (name, stamp, set) in &traced {
                    // 注册后链接过的名字（variable/global 装 link 不查
                    // trace——upvar-8.7 只拦 upvar/global 命令）在清场时
                    // 的解析键已不是 F{idx}:name：旧形的火经 resolve_loc
                    // 跟链，F 记录 miss（随表清场离场），解析目标上的记
                    // 录照旧在席触发——两形分别复刻。
                    if self.trace_stamp_of(name) == *stamp {
                        let _ = self.fire_trace_snapshot(stamp, name, None, "unset", Some(set), true);
                    } else {
                        let _ = self.fire_traces(name, None, "unset");
                    }
                }
                self.err_info = saved_info;
                self.err_fresh = saved_fresh;
                self.err_code_raised = saved_raised;
                self.err_pending_chain = saved_chain;
                self.err_pending_top = saved_pending;
            }
        }

        // Pop the frame and leave the definition namespace; the emptied
        // frame goes to the pool for the next call (its maps keep their
        // allocation).  Pool depth is naturally bounded by recursion.
        // The frame's `global`/`upvar #0` links die with it: their
        // valueless phantom entries leave the table first (d27 p21).
        self.drop_frame_global_links(self.frames.len() - 1);
        let popped_idx = self.frames.len();
        let mut popped = self.frames.pop().unwrap();
        // Frame-scoped `array default` entries die with the frame (their
        // stamp keys embed the frame index; a recycled frame must not
        // inherit them).
        if !self.array_defaults.is_empty() {
            let prefix = format!("F{}:", popped_idx);
            self.array_defaults.retain(|k, _| !k.starts_with(&prefix));
        }
        popped.reset_var_state();
        popped.consts = None;
        popped.upvars.clear();
        popped.local_procs.clear();
        popped.deferred_scripts.clear();
        popped.slots.clear();
        popped.slot_aliased.clear();
        popped.has_aliased = false;
        popped.link_keys.clear();
        popped.slot_table = None;
        popped.compiled = None;
        popped.proc_name = None;
        popped.unit_file = None;
        popped.unit_base = 0;
        popped.lambda_term = None;
        popped.is_ns_frame = false;
        popped.call_src = None;
        popped.call_span = rtcl_parser::SrcSpan { start: 0, end: 0 };
        // Kept (cleared, with capacity) — the pooled frame reuses the
        // buffer for its next invocation's `info level 0` words.
        popped.level0.clear();
        if popped.tailcall.is_some() {
            popped.tailcall = None;
        }
        // `popped.ns`/`popped.call_ns` are retained (see the prologue):
        // the next invocation's identity checks decide whether they are
        // replaced; the pooled frame keeps at most two namespace `Rc`s.
        if self.frame_pool.len() < 32 {
            self.frame_pool.push(popped);
        }
        // Frame-local trace state died with the frame table reset above
        // (D1 步骤 4：trace 挂 vt 的 Var——快照火后随 reset 清空，无键
        // 可漏)。`array startsearch` iterations and mutation stamps belong
        // to the frame: a proc that returns without `donesearch` must not
        // leak them into the next call reusing this frame index.
        // D1 步骤 3：搜索/戳键 = 宿主 VarRef——帧宿主（Frame(idx)）的
        // 条目随帧出清；全局宿主条目不受影响。
        if !self.array_searches.is_empty() || !self.array_stamps.is_empty() {
            let dead = super::vararena::TableId::Frame(self.frames.len() as u32);
            let frame_host = |k: &super::vararena::VarRef| {
                matches!(&k.table, super::vararena::TableId::Array(h) if h.table == dead)
            };
            self.array_searches.retain(|k, _| !frame_host(k));
            self.array_stamps.retain(|k, _| !frame_host(k));
        }
        self.current_namespace = prev_namespace;
        self.call_depth -= 1;

        // Execution traces: the frame is gone; `leave` fires with the
        // completion code and result — deferred returns decode first
        // (tclsh: a body ending `return $a` reports `foo 0 1 leave`,
        // D-39②).  A handler error REPLACES the command's outcome while
        // the record stays registered (D-39③).  Only a traced entry
        // pushed a context (and has the key/cmdtext to report); a trace
        // registered mid-body does not fire for the already-running
        // invocation (tclsh-probed above).
        if traced_entry {
            self.exec_step_stack.pop();
            if !self.exec_traces.is_empty() {
                if let Some((exec_key, exec_cmdtext)) = &leave_ctx {
                    let pair = match &final_result {
                        Ok(v) => Some(("0", v.as_str().to_string())),
                        Err(e) if self.err_is_error(e) => {
                            Some(("1", e.message_text().to_string()))
                        }
                        Err(e) if e.is_return() => {
                            let code = e.deferred_code();
                            if code == 0 || code < 0 {
                                Some(("0", e.message_text()))
                            } else if code == 1 {
                                Some(("1", e.message_text()))
                            } else if code == 3 {
                                Some(("3", String::new()))
                            } else if code == 4 {
                                Some(("4", String::new()))
                            } else {
                                None
                            }
                        }
                        Err(e) if e.is_break() => Some(("3", String::new())),
                        Err(e) if e.is_continue() => Some(("4", String::new())),
                        _ => None,
                    };
                    if let Some((code, res)) = pair {
                        if let Err(le) = self
                            .exec_fire_leave(exec_key, exec_cmdtext, code, &res, None)
                        {
                            return Err(le);
                        }
                    }
                }
            }
        }

        // The command a `tailcall` named when it named no proc, run where
        // the frame stood: the caller's scope, the frame already gone, the
        // command looked up where the tailcall ran (tclsh `lookupNsPtr`).
        if let Some((ns, tc_values)) = tailcall_deferred {
            self.cmd_lookup_ns = Some(ns);
            let r = self.dispatch_values(&tc_values);
            if let Err(e) = &r {
                if self.err_is_error(e) {
                    self.log_tailcalled(&tc_values, e);
                }
            }
            return r;
        }

        match final_result {
            Ok(v) => Ok(v),
            Err(e) => {
                if e.is_return() {
                    match &e {
                        Error::ControlFlow { level, value, error_info, error_code, .. } => {
                            // Propagate -errorcode to the global variable;
                            // -errorinfo only rides along with an actual
                            // error completion (a `return -code ok
                            // -errorinfo ...` leaves ::errorInfo alone).
                            // D-6 回归修复：-errorcode 仅在**实际 error
                            // 完成**（-code error）时落 ::errorCode——
                            // 原实现无差别写入，`return -errorcode {A B} v`
                            // 把抬升点码污染到下一错误（tclsh ec1/ec2：
                            // return 的 -errorcode 不写全局）。
                            if let Some(code) = error_code {
                                if *level == 1 {
                                    let _ = self.set_var("::errorCode", Value::from_str(code));
                                    self.err_code_raised = true;
                                }
                            }
                            let val = value.clone().unwrap_or_default();
                            match *level {
                                0 => {
                                    // Plain return (level=0 means just return the value)
                                    Ok(val)
                                }
                                n if n < 0 => {
                                    // D-5③ 复合编码 -(ret_level*10 + code)：每过
                                    // 一个 proc 边界 ret_level 降 1；降到 1 的
                                    // 边界按 code 物化（tclsh：-level 2 -code
                                    // error 在两层之上物化）。
                                    let (ret_level, code) = ((-n) / 10, (-n) % 10);
                                    if ret_level > 1 {
                                        Err(Error::ControlFlow {
                                            kind: crate::error::ControlFlow::Return,
                                            value: value.clone(),
                                            level: -((ret_level - 1) * 10 + code),
                                            error_info: error_info.clone(),
                                            error_code: error_code.clone(),
                                        })
                                    } else {
                                        match code {
                                            1 => {
                                                let base = match error_info.as_deref() {
                                                    Some(s) if !s.is_empty() => s.to_string(),
                                                    _ => val.as_str().to_string(),
                                                };
                                                self.err_info = Some(base);
                                                self.err_fresh = false;
                                                self.err_pending_top = None;
                                                self.err_pending_chain.clear();
                                                self.err_force_inner = true;
                                                self.err_while_exec = error_info
                                                    .as_deref()
                                                    .map(|s| s.is_empty())
                                                    .unwrap_or(true);
                                                if let Some(info) = error_info {
                                                    let _ = self.set_var(
                                                        "::errorInfo",
                                                        Value::from_str(info),
                                                    );
                                                }
                                                Err(Error::ControlFlow {
                                                    kind: crate::error::ControlFlow::Error,
                                                    value: Some(val),
                                                    level: 1,
                                                    error_info: error_info.clone(),
                                                    error_code: error_code.clone(),
                                                })
                                            },
                                            3 => Err(Error::ControlFlow {
                                                kind: crate::error::ControlFlow::Break,
                                                value: Some(val),
                                                level: 1,
                                                error_info: None,
                                                error_code: None,
                                            }),
                                            4 => Err(Error::ControlFlow {
                                                kind: crate::error::ControlFlow::Continue,
                                                value: Some(val),
                                                level: 1,
                                                error_info: None,
                                                error_code: None,
                                            }),
                                            // 用户码（≥5 / 负数）：ret_level 1
                                            // 的边界按原码物化（tclsh
                                            // TclUpdateReturnInfo：returnLevel
                                            // 归零后 code = returnCode 原样
                                            // 返回——完成码 7 穿过此边界仍是
                                            // 7，catch 报 7，options -level 0）。
                                            // Return kind + level 槽 = 原码。
                                            // code 0 = 普通 return（-level N
                                            // 值形式）在此边界正常完成。
                                            0 => Ok(val),
                                            _ => Err(Error::ControlFlow {
                                                kind: crate::error::ControlFlow::Return,
                                                value: value.clone(),
                                                level: code,
                                                error_info: error_info.clone(),
                                                error_code: error_code.clone(),
                                            }),
                                        }
                                    }
                                }
                                1 => {
                                    // return -code error "msg" → propagate as error,
                                    // preserving any -errorinfo / -errorcode options.
                                    // 帧边界物化：基 = EI（非空）或 msg；本帧不出
                                    // procedure 帧；首个调用方站点设 INNER。
                                    let base = match error_info.as_deref() {
                                        Some(s) if !s.is_empty() => s.to_string(),
                                        _ => val.as_str().to_string(),
                                    };
                                    self.err_info = Some(base);
                                    self.err_fresh = false;
                                    self.err_pending_top = None;
                                    self.err_pending_chain.clear();
                                    self.err_force_inner = true;
                                    self.err_while_exec = error_info
                                        .as_deref()
                                        .map(|s| s.is_empty())
                                        .unwrap_or(true);
                                    if let Some(info) = error_info {
                                        let _ = self.set_var("::errorInfo", Value::from_str(info));
                                    }
                                    Err(Error::ControlFlow {
                                        kind: crate::error::ControlFlow::Error,
                                        value: Some(val),
                                        level: 1,
                                        error_info: error_info.clone(),
                                        error_code: error_code.clone(),
                                    })
                                }
                                3 => {
                                    // return -code break: the break that
                                    // reaches the caller carries the
                                    // return's value (tclsh: `return -code
                                    // break x` in a proc → `catch r` m=x).
                                    Err(Error::ControlFlow {
                                        kind: crate::error::ControlFlow::Break,
                                        value: Some(val),
                                        level: 1,
                                        error_info: None,
                                        error_code: None,
                                    })
                                }
                                4 => {
                                    // return -code continue: value carried
                                    // the same way.
                                    Err(Error::ControlFlow {
                                        kind: crate::error::ControlFlow::Continue,
                                        value: Some(val),
                                        level: 1,
                                        error_info: None,
                                        error_code: None,
                                    })
                                }
                                // 已物化原码（level 槽 ≥5）：完成码穿透
                                // proc 边界不解码（tclsh：非 TCL_RETURN
                                // 完成码不触发 TclUpdateReturnInfo）。
                                _ => Err(e),
                            }
                        }
                        _ => Ok(Value::empty()),
                    }
                } else {
                    Err(e)
                }
            }
        }
    }

    /// The log event of a command dispatched from words alone — a `tailcall`
    /// target, once its frame is gone.  No script site records it, so the
    /// dispatcher does (tclsh `TEOV_Error` → `TclLogCommandInfo`): the
    /// 帧重优化批：proc 入口的执行 trace 装配（原 call_proc 的
    /// traced_entry 臂，逐字保持）——resolve_command_key 的多探 +
    /// from_list 装配 + enterstep push 只在 trace 在席时驻留专帧，常规
    /// 调用的热帧不再为它保留活集位。
    #[inline(never)]
    fn proc_trace_enter(&mut self, proc_name: &str, args: &[Value]) -> Result<(String, String)> {
        let exec_key = super::commands::proc::resolve_command_key(self, proc_name)
            .unwrap_or_else(|| proc_name.to_string());
        let exec_cmdtext = Value::from_list(args).as_str().to_string();
        self.exec_fire_enter(&exec_key, &exec_cmdtext, None)?;
        self.exec_step_stack.push(exec_key.clone());
        Ok((exec_key, exec_cmdtext))
    }

    /// words in list form; `while executing` while the errorInfo is still
    /// empty, `invoked from within` once something deeper has logged,
    /// nothing when the raise site logged for itself (an `error` with its
    /// own `-errorinfo`, `err_skip_log`).  The event also starts a fresh
    /// `-errorstack`: its INNER entry is the words unless the raise site
    /// brought its own form (expr's `syntax`).
    fn log_tailcalled(&mut self, words: &[Value], e: &Error) {
        if self.err_skip_log {
            return;
        }
        let text = Value::from_list(words).as_str().to_string();
        // A raise site that parked an INNER form of its own (expr's
        // `syntax`) keeps it.  `returnImm` is the script form of
        // `error`/`return`; invoked by words, the command is its own inner
        // context (`INNER {error x3}`) — as is any command with nothing
        // parked (`INNER {nosuch a b}`).
        let raise_site_form = match self.err_pending_inner.as_deref() {
            None => false,
            Some(p) if p.starts_with("returnImm") => false,
            Some(_) => true,
        };
        if !raise_site_form {
            self.err_pending_inner = Some(text.clone());
        }
        // The keyword is tclsh's: the frame is the error's first
        // (`while executing`) while the errorInfo holds no more than the
        // message — an ARITH raise site reports the bare message and no
        // frame of its own — and `invoked from within` once it holds more
        // (an expr parse error's `(parsing expression …)` line, or frames
        // logged in a body the command ran).
        let msg = e.message_text();
        self.err_while_exec = self.err_info.as_deref() == Some(msg.as_str());
        // The parked form goes on the stack only when the raise site
        // logged: the first frame of an error builds a fresh stack, an
        // error logged deeper already carries the deeper entry.
        std::mem::take(&mut self.err_force_inner);
        self.err_force_inner = raise_site_form;
        // tclsh counts the error line from the start of the command's own
        // text, which here is the whole of it.
        self.err_harness_frame_words(&e.message_text(), &text, 1, Some(words), None);
        // The raise site's log is an event of its own in tclsh: its scope
        // is on the stack once more.
        if raise_site_form {
            self.err_log_call();
        }
        // Nothing consumed them (the errorInfo was given): drop what this
        // armed, so it cannot colour the next error.
        self.err_force_inner = false;
        self.err_while_exec = false;
        self.err_pending_inner = None;
    }
}

/// The proc a `tailcall` target names, with the key it is registered
/// under — looked up in dispatch's order (`dispatch_values_inner`): a
/// simple name inside a namespace resolves there before the bare-keyed
/// global one. `resolve_command_key` probes the exact key first and so
/// finds the global `p` first; inside `namespace eval a` with both `p`
/// and `a::p` that dispatched the wrong proc. Targets this misses (an
/// import alias, a built-in) take the ordinary dispatch path.
fn tailcall_proc_target(interp: &Interp, name: &str) -> Option<(Rc<ProcDef>, String)> {
    if interp.syms.borrow().get(interp.current_namespace) != "::"
        && !name.starts_with("::")
        && !name.contains("::")
    {
        let qualified =
            super::commands::namespace::qualify(interp.syms.borrow().get(interp.current_namespace), name);
        if let Some(p) = interp.cmd.procs.get(&qualified) {
            return Some((Rc::clone(p), qualified));
        }
    }
    interp
        .cmd.procs
        .get(name)
        .map(|p| (Rc::clone(p), name.to_string()))
}

/// 帧重优化批：proc arity 错误的 usage 装配（原 call_proc arity 臂，
/// 逐字保持）——Tcl list-quote 命令词（"{}"、"{a b  c}"）、参数描述符
/// 原样拼（"?arg ...?"）；`next` 帧 params[0]（合成方法名词）不进
/// usage。冷路径离驻留链：热帧只留判空与 errorCode 安装。
#[inline(never)]
fn proc_arity_error(
    interp: &mut Interp,
    proc_name: &str,
    params: &[(String, Option<String>)],
    has_args: bool,
    next_frame: bool,
    objc: usize,
) -> Error {
    // ensemble rewrite 在席（namespace-50.x 钉族）：头 = 根 ensemble
    // 调用词（source[0..removed]），且跳过 map 前缀注入绑定的前
    // inserted-1 个参数描述符（50.1: {bb foo} 绑 c → "a b d ?e? ..."）。
    // desiredObjs 长度（1 + 渲染参数数）< inserted → 放弃改写（oracle
    // tclIndexObj.c 复杂度守卫——ProcWrongNumArgs 传的 objc = numArgs+1
    // 而非调用 objc；ens3-C 钉形：-parameters 的 0 参 proc 回原名）。
    // 状态复位由 dispatch restore（此处 take 后原样放回——D2：载体 =
    // interp.ens_rewrite）。
    let taken = interp.ens_rewrite.take();
    let desired_len = 1 + params.len() - if has_args { 1 } else { 0 };
    let rewrite = match &taken {
        Some(rw) if desired_len < rw.inserted => {
            interp.ens_rewrite = taken;
            None
        }
        other => other.clone(),
    };
    let _ = objc;
    let name_word = if let Some(rw) = &rewrite {
        crate::error::Error::ens_rewrite_head(rw)
    } else if proc_name == "apply lambdaExpr" {
        // Synthetic apply frame: Tcl renders this prefix literally.
        proc_name.to_string()
    } else {
        crate::value::tcl_quote(proc_name)
    };
    let skip_params = rewrite
        .as_ref()
        .map(|r| r.inserted.saturating_sub(1))
        .unwrap_or(0);
    let mut usage = name_word;
    let mut skipped = 0usize;
    for (i, (p, d)) in params.iter().enumerate() {
        // `next` 帧：params[0] 是合成的方法名参数（实参里的方法词），
        // tclsh 的 usage 不含它。
        if next_frame && i == 0 {
            continue;
        }
        // rewrite：map 前缀注入绑定的前导参数不进 usage。
        if skipped < skip_params {
            skipped += 1;
            continue;
        }
        usage.push(' ');
        if has_args && i == params.len() - 1 {
            usage.push_str("?arg ...?");
        } else if d.is_some() {
            usage.push('?');
            usage.push_str(p);
            usage.push('?');
        } else {
            usage.push_str(p);
        }
    }
    Error::Msg(format!("wrong # args: should be \"{}\"", usage))
}

/// 帧重优化批：statics 回写（tailcall 重绑臂，原装配逐字保持）——keys
/// collect + 逐名读帧离驻留链；回写后清表（重绑目标以空 statics 起步）。
#[inline(never)]
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
// perf-lint:expect(PERF009, reason = "mutates Rc<HashMap> in place via Rc::make_mut and replaces pointer")
fn statics_writeback(interp: &mut Interp, statics: &mut Rc<HashMap<String, Value>>, proc_name: &str) {
    if statics.is_empty() {
        return;
    }
    if let Some(frame) = interp.frames.last() {
        let snames: Vec<String> = statics.keys().cloned().collect();
        for sname in &snames {
            // D1 步骤 2：回写读走帧 vt（frame_local_get——vt 权威读 +
            // debug 双读对拍）。
            if let Some(val) = super::vars::frame_local_get(frame, sname) {
                Rc::make_mut(statics).insert(sname.clone(), val.clone());
            }
        }
    }
    if let Some(pdef) = interp.cmd.procs.get_mut(proc_name) {
        Rc::make_mut(pdef).statics = Rc::clone(statics);
        // The map entry was replaced: age every
        // call-site token / resolution-cache entry
        // holding a def clone.  Statics-bearing procs
        // are never hot-loop material — one u64 bump.
        interp.note_cmd_mutation();
    }
    *statics = Rc::new(HashMap::default());
}

/// 帧重优化批：statics 回写（帧出口 epilogue 臂，原装配逐字保持——
/// `updated` 副本写回 def，不动调用方的 current_statics）。冷路径离
/// 驻留链。
#[inline(never)]
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
// perf-lint:expect(PERF009, reason = "conditionally clones Rc<HashMap> for epilogue writeback")
fn statics_writeback_epilogue(interp: &mut Interp, statics: &Rc<HashMap<String, Value>>, proc_name: &str) {
    if let Some(frame) = interp.frames.last() {
        let mut updated = Rc::clone(statics);
        for sname in updated.keys().cloned().collect::<Vec<_>>() {
            // D1 步骤 2：回写读走帧 vt（frame_local_get 同上）。
            if let Some(val) = super::vars::frame_local_get(frame, &sname) {
                Rc::make_mut(&mut updated).insert(sname, val.clone());
            }
        }
        if let Some(pdef) = interp.cmd.procs.get_mut(proc_name) {
            Rc::make_mut(pdef).statics = updated;
            // See the tail-call write-back: the entry was
            // replaced, so cached def handles must age out.
            interp.note_cmd_mutation();
        }
    }
}

/// The namespace part of a qualified proc name: `::foo::p` → `::foo`,
/// `::p` → `::`, bare `p` → `::`.  The root case hands out the shared
/// [`Interp::ns_root`] — a global-scope proc call allocates nothing here.
// perf-lint:expect(PERF001, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
fn ns_of_qualified(interp: &mut Interp, name: &str) -> perf_guard::SymId {
    match rfind_ns_sep(name) {
        Some(0) | None => interp.ns_root,
        Some(pos) => {
            let prefix = &name[..pos];
            // 快路径：已是规范 `::ns` 形态（非 `:::` 前缀），优先复用池化帧
            // 保留的 `frame.ns` 或 `current_namespace`——SymId 值等比较命中
            // 即零分配（interned 同名同 id）。
            if prefix.starts_with("::") && !prefix[2..].starts_with(':') {
                if let Some(f) = interp.frames.last() {
                    if let Some(ns) = f.ns {
                        if interp.syms.borrow().get(ns) == prefix {
                            return ns;
                        }
                    }
                }
                if interp.syms.borrow().get(interp.current_namespace) == prefix {
                    return interp.current_namespace;
                }
                return interp.syms.borrow_mut().intern(prefix);
            }
            interp.syms
                .borrow_mut()
                .intern(&format!("::{}", prefix.trim_start_matches("::")))
        }
    }
}

impl Interp {
    /// fast 入口参数直读（jit fast 装箱加速）：当前帧以 `code` 为槽表
    /// （slot_mode 同源——call_proc 的 E2 门把这枚 Rc 装进 slot_table）
    /// 且前 `n` 槽无链接别名时，返回这些槽的值拷贝（params-first 绑定
    /// 序 == code.locals()[0..n]，slot[i] 即第 i 个实参/默认值/args 列
    /// 表）。None = 非槽帧（apply/顶层/名键回落）/异源槽表/参数段含
    /// upvar/global/variable 别名——调用方回落逐名 get_var（旧协议）。
    /// 语义锚：slot_mode 帧里 get_var(locals[i]) 对未别名槽就走
    /// slots[i]（slot_index_of 线性扫描）——直读与逐名同源。
    pub fn jit_frame_param_values(
        &self,
        // perf-lint:expect(PERF009, reason = "uses Rc::ptr_eq identity against frame.slot_table")
        code: &Rc<rtcl_ir::bytecode::ByteCode>,
        n: usize,
    ) -> Option<Vec<crate::value::Value>> {
        let f = self.frames.last()?;
        {
            let t = f.slot_table.as_ref()?;
            if !Rc::ptr_eq(t, code) {
                return None;
            }
        }
        if f.slots.len() < n {
            return None;
        }
        if f.has_aliased {
            for st in f.slot_aliased.iter().take(n) {
                if *st {
                    return None;
                }
            }
        }
        Some(f.slots[..n].to_vec())
    }

    /// 编译体 → 注册名反查（fast 错误冷路径的 (procedure "name") 帧）。
    // perf-lint:expect(PERF009, reason = "uses Rc::ptr_eq identity against def.compiled")
    pub fn jit_proc_name_of(&self, code: &Rc<rtcl_ir::bytecode::ByteCode>) -> Option<String> {
        for (k, def) in self.cmd.procs.iter() {
            if let Some(cc) = &def.compiled {
                if Rc::ptr_eq(cc, code) {
                    return Some(k.to_string());
                }
            }
        }
        None
    }

    /// 枚举命名空间内所有可 JIT 编译的 proc（module 级打包用）。
    /// `ns` 如 `"::math"` 或 `"math"`（`"::"` 返回全局命名空间直接 proc）。
    /// 返回按注册名排序的 `(fq_name, ByteCode)`，保证构建产物确定性。
    pub fn jit_namespace_procs(&self, ns: &str) -> Vec<(String, Rc<rtcl_ir::bytecode::ByteCode>)> {
        let trimmed = ns.trim();
        let prefix = if trimmed.is_empty() || trimmed == "::" {
            String::new()
        } else {
            let norm = trimmed.trim_start_matches("::").trim_end_matches("::");
            format!("::{norm}::")
        };
        let mut out = Vec::new();
        for (k, def) in self.cmd.procs.iter() {
            if !def.statics.is_empty() {
                continue;
            }
            let Some(cc) = &def.compiled else { continue };
            let name: &str = k.as_ref();
            let matched = if prefix.is_empty() {
                // 全局命名空间：不含 "::" 或仅含前导 "::" 且无子命名空间。
                !name.contains("::")
                    || (name.starts_with("::") && !name[2..].contains("::"))
            } else {
                name.starts_with(&prefix) && !name[prefix.len()..].contains("::")
            };
            if matched {
                out.push((name.to_string(), Rc::clone(cc)));
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// 读取 proc 的形参列表（fn/module 打包与 cost 模型自省用）。
    pub fn jit_proc_params(&self, name: &str) -> Option<Vec<String>> {
        let def = self
            .cmd.procs
            .get(name)
            .or_else(|| self.cmd.procs.get(name.trim_start_matches("::")))
            .or_else(|| {
                let fq = format!("::{}", name.trim_start_matches("::"));
                self.cmd.procs.get(fq.as_str())
            })?;
        Some(def.params.iter().map(|(p, _)| p.clone()).collect())
    }

    /// fast-tier 目标自省（rtcl-jit resolve_proc 冷融合用）：名字是
    /// 普通 proc（无 trace/statics）→ 其编译体 Rc（调用方再判 fast
    /// 形状）；否则 None（内建/未知/复杂形状走分派回落）。
    ///
    /// cmd_cache 未命中时**直接落 procs 表按限定名解析**（namespace eval /
    /// generation bump 可在不经分派的情况下清空当前命名空间缓存——定义后
    /// 未调用先编译的 proc 不能因此不可见）。
    pub fn jit_proc_code(&mut self, name: &str) -> Option<Rc<rtcl_ir::bytecode::ByteCode>> {
        if !self.exec_traces.is_empty() {
            return None;
        }
        // 合并语义（master SymId 键 × wasm 缓存未命中回填）：命中 4B SymId
        // 槽键直取编译体；未命中按限定名落 procs 表（裸名 / 当前命名空间
        // 限定 / 全局限定三形——namespace eval / generation bump 可不经分
        // 派清空当前命名空间缓存，定义后未调用先编译的 proc 不能因此不可见）。
        match self.cmd_cache_get(name) {
            Some(super::ResolvedCmd::Proc(key_id)) => {
                let def = self.cmd.procs.get(self.syms.borrow().get(key_id))?;
                if !def.statics.is_empty() {
                    return None;
                }
                return def.compiled.clone();
            }
            _ => {}
        }
        let qualified =
            crate::interp::commands::namespace::qualify(self.syms.borrow().get(self.current_namespace), name);
        let global = format!("::{}", name.trim_start_matches("::"));
        for cand in [name.to_string(), qualified, global] {
            if let Some(def) = self.cmd.procs.get(cand.as_str()) {
                if !def.statics.is_empty() {
                    return None;
                }
                return def.compiled.clone();
            }
        }
        None
    }

    /// JIT 直呼快路径（call_argv 直连路由的 dispatch 免除层）：
    /// cmd_cache 命中 proc 且形状门过 → 精简帧机器（call_proc 的
    /// 无循环/无 trace/无 statics 版；epilogue 语义逐项复刻——
    /// break/continue 转错、(procedure …) 帧、deferred/local-proc/
    /// var-trace 兜底、return -code 解码、帧池归还）。形状门不过或
    /// 非 proc → None（调用方退回 dispatch_values 全链）。
    ///
    /// 不支持的形态（在门或兜底里保持正确）：
    /// - 执行 trace：入口门排除（enter/leave 语境依赖全链）
    /// - statics：入口门排除（statics 注入/回写依赖 call_proc 循环）
    /// - tailcall：出口检测——弹帧后按重分派语义交 dispatch_values
    ///   （同深度：帧已弹，目标帧顶替；无 (procedure "P") 帧——
    ///   与 call_proc 的帧复用语义一致）
    /// - apply/OO：level0_override/prelink 仅由那些入口武装——
    ///   本路径不读（cmd_cache 的 proc 键不含它们）
    pub fn jit_call_proc_direct(&mut self, name: &str, args: &[Value]) -> Option<Result<Value>> {
        if !self.exec_traces.is_empty() {
            return None;
        }
        let def = match self.cmd_cache_get(name) {
            Some(super::ResolvedCmd::Proc(key_id)) => {
                self.cmd.procs.get(self.syms.borrow().get(key_id)).cloned()?
            }
            _ => return None,
        };
        if !def.statics.is_empty() {
            return None;
        }
        // 名字借用调用方切片（call_proc 的 Cow::Borrowed 同款——每调用
        // 一次 Rc<str> 堆分配即 ~40ns，fib A/B 实证）。
        let key: &str = name;
        if !self.no_limit_dbg && self.call_depth + self.eval_depth > self.max_call_depth {
            return Some(Err(Error::recursion_limit()));
        }
        self.call_depth += 1;

        // 定义命名空间（与 call_proc 同源：注册名的限定前缀）。
        let prev_namespace = self.current_namespace.clone();
        // Pool invariant: popped frames are fully cleared (see call_proc).
        let mut frame = match self.frame_pool.pop() {
            Some(f) => f,
            None => Box::new(CallFrame {
                // D1 步骤 2：帧变量表（TableId::Frame(帧栈下标) 身份）。
                vt: super::vararena::VarTable::new_frame(self.frames.len() as u32),
                locals_order: Vec::new(),
                consts: None,
                upvars: UpvarMap::default(),
                ns: None,
                call_ns: None,
                local_procs: Vec::new(),
                deferred_scripts: Vec::new(),
                slots: Vec::with_capacity(8),
                slot_aliased: Vec::new(),
                has_aliased: false,
                link_keys: Vec::new(),
                slot_table: None,
                compiled: None,
                tailcall: None,
                level0: Vec::new(),
                ns_depth: 0,
                proc_name: None,
                call_line: 0,
                unit_file: None,
                unit_base: 0,
                lambda_term: None,
                is_ns_frame: false,
                call_src: None,
                call_span: rtcl_parser::SrcSpan { start: 0, end: 0 },
            }),
        };
        // SymId 值等 + Copy：身份检查写化简为普通赋值（interned 语义下
        // 同名同 id，ptr_eq 舞蹈不再需要）。
        frame.call_ns = Some(prev_namespace);
        // X15/info-frame：帧的 proc 名（named proc 有——apply/顶层 None）。
        frame.proc_name = Some(name.to_string());
        // X15/info-frame provenance（call_proc 同款——jit 直调帧同律）。
        frame.unit_file = def.src_file.clone();
        frame.unit_base = def.body_base;
        frame.lambda_term = def.lambda_term.clone();
        frame.call_line = self.cur_cmd_line_abs.max(self.cur_cmd_line);
        frame.call_src = Some(Rc::clone(&self.cur_source));
        frame.call_span = self.cur_cmd_text;
        frame.ns_depth = self.ns_level0.len();
        self.frames.push(frame);
        // D1 步骤 2：帧表身份随栈位刷新（call_proc 同款）。
        let frame_idx = self.frames.len() - 1;
        self.frames[frame_idx].bind_var_table(frame_idx);

        // slot-locals 门 + 种子（call_proc 同款——params 对齐 + 无
        // statics；OO prelink 槽的 LOAD-BEARING 不变量同源）。池不变式：
        // 槽向量已空，无需 clear。D3 F3：有效编译单元解析（epoch 失配
        // 重编译，见 call_proc 同名注）——JIT 直调入口与 call_proc 同构。
        let effective: Option<Rc<rtcl_parser::ByteCode>> = match &def.compiled {
            Some(code) if !code.fallback && super::vm_exec::bytecode_applicable(self) => {
                if code.epoch == self.tier1_epoch {
                    Some(Rc::clone(code))
                } else {
                    super::vm_exec::recompile_stale_body(self, code, &def.params, &def.body)
                }
            }
            _ => None,
        };
        let slot_mode = match &effective {
            Some(code)
                if !code.locals().is_empty()
                    && code.params_aligned == Some(def.params.len()) =>
            {
                let table = Rc::clone(code);
                let n = code.locals().len();
                let frame = self.frames.last_mut().unwrap();
                frame.slots.resize(n, Value::unset());
                frame.slot_table = Some(Rc::clone(&table));
                frame.compiled = Some(table);
                true
            }
            _ => {
                let frame = self.frames.last_mut().unwrap();
                frame.slot_table = None;
                frame.compiled = match &def.compiled {
                    Some(code) if !code.fallback => Some(Rc::clone(code)),
                    _ => None,
                };
                false
            }
        };

        // 定义命名空间入帧（identity-checked 写，call_proc 同款）。
        {
            let def_ns = ns_of_qualified(self, &key);
            if self.current_namespace != def_ns {
                self.current_namespace = def_ns;
            }
            let frame = self.frames.last_mut().unwrap();
            frame.ns = Some(def_ns);
        }

        let has_args = def.params.last().map(|(p, _)| p.as_str()) == Some("args");
        let regular_params = if has_args {
            &def.params[..def.params.len() - 1]
        } else {
            &def.params[..]
        };

        // arity 检查（tclsh 同款报错形状）。
        {
            let num_args = args.len().saturating_sub(1);
            let mut arity_ok = has_args || num_args <= regular_params.len();
            if arity_ok {
                for (i, (_, d)) in regular_params.iter().enumerate() {
                    if i >= num_args && d.is_none() {
                        arity_ok = false;
                        break;
                    }
                }
            }
            if !arity_ok {
                super::commands::list::set_error_code(self, "TCL WRONGARGS");
                let e = proc_arity_error(self, &key, &def.params, has_args, false, args.len());
                // 帧清理走共享出口（self.frames 已 push）。
                self.jit_frame_epilogue_pop(prev_namespace);
                self.call_depth -= 1;
                return Some(Err(e));
            }
        }

        // 位置绑定 + args 包（call_proc 同款）。
        {
            let frame = self.frames.last_mut().unwrap();
            for (i, (param, default)) in regular_params.iter().enumerate() {
                let value = if i + 1 < args.len() {
                    args[i + 1].clone()
                } else if let Some(d) = default {
                    Value::from_str(d)
                } else {
                    Value::empty()
                };
                if slot_mode {
                    frame.slots[i] = value;
                } else {
                    super::vars::frame_local_insert(frame, param.clone(), value);
                }
            }
        }
        if has_args {
            let remaining_start = regular_params.len() + 1;
            let remaining: Vec<Value> = if remaining_start < args.len() {
                args[remaining_start..].to_vec()
            } else {
                Vec::new()
            };
            let list_str = Value::from_list(&remaining).as_str().to_string();
            let frame = self.frames.last_mut().unwrap();
            if slot_mode {
                frame.slots[regular_params.len()] = Value::from_str(&list_str);
            } else {
                super::vars::frame_local_insert(frame, "args".to_string(), Value::from_str(&list_str));
            }
        }
        {
            let frame = self.frames.last_mut().unwrap();
            if frame.level0.is_empty() {
                frame.level0.extend(args.iter().cloned());
            }
        }

        // 体执行（Site A 钩子优先；gate 与 call_proc 一致——D3 F3 同款
        // effective 解析：epoch 失配已在上面重编译）。
        let result = match &effective {
            Some(code) => {
                if code.jit_skip.get() {
                    super::vm_exec::exec_bytecode(self, code)
                } else {
                    match super::vm_exec::proc_body_executor(self, code) {
                        Some(r) => r,
                        None => super::vm_exec::exec_bytecode(self, code),
                    }
                }
            }
            _ => {
                if def.compiled.is_some() {
                    self.next_eval_lexical = true;
                }
                self.eval(&def.body)
            }
        };

        // Coroutine suspension: the frame stack above the coroutine
        // base freezes into the record — no epilogue, no pop, no depth
        // change (the resume replays this exact frame).
        if let Err(e) = &result {
            if e.is_suspend() {
                return Some(Err(e.clone()));
            }
        }

        // ── Epilogue（call_proc 语义复刻）────────────────────────────
        // tailcall：弹帧后重分派（帧顶替、同深度、无 P 帧）。
        let result = match result {
            Err(e) if e.is_tail_call() => {
                let tc_args = match self.frames.last_mut().unwrap().tailcall.take() {
                    Some(a) => a,
                    None => match e.into_tail_call_args() {
                        Some(a) => a,
                        None => Vec::new(),
                    },
                };
                self.jit_frame_epilogue_pop(prev_namespace);
                self.call_depth -= 1;
                if tc_args.is_empty() {
                    return Some(Ok(Value::empty()));
                }
                let vals: Vec<Value> =
                    tc_args.iter().map(|s| Value::from_str(s)).collect();
                return Some(self.dispatch_values(&vals));
            }
            r => r,
        };

        // break/continue 逃逸转错（proc 边界，tclsh proc-old-5.14）。
        let result = match result {
            Err(e) if e.is_break() || e.is_continue() => {
                let msg = if e.is_break() {
                    "invoked \"break\" outside of a loop"
                } else {
                    "invoked \"continue\" outside of a loop"
                };
                self.err_info = Some(msg.to_string());
                self.err_fresh = false;
                self.err_line = 1;
                super::commands::list::set_error_code(self, "TCL RESULT UNEXPECTED");
                Err(Error::Msg(msg.to_string()))
            }
            other => other,
        };

        // `(procedure "name" line N)` 出口帧。
        if let Err(e) = &result {
            if self.err_is_error(e) {
                let tag = format!("procedure \"{}\"", key);
                self.err_exit_frame(&tag);
            }
        }

        // deferred / local procs / var-trace 兜底（无则零成本）。
        {
            let (scripts, procs_to_delete) = match self.frames.last() {
                Some(frame) => (
                    frame.deferred_scripts.clone(),
                    frame.local_procs.clone(),
                ),
                None => (Vec::new(), Vec::new()),
            };
            if !scripts.is_empty() {
                for script in scripts.iter().rev() {
                    let _ = self.eval_isolated(script);
                }
            }
            if !procs_to_delete.is_empty() {
                for pname in &procs_to_delete {
                    super::vm_exec::note_tier1_mutation(self, pname);
                    if let Some(def) = self.cmd.procs.remove(pname) {
                        self.purge_proc_artifacts(&def);
                    }
                    self.cmd.commands.remove(pname);
                    self.aliases.remove(pname);
                    self.note_delete_command(pname);
                }
                self.note_cmd_mutation();
            }
        }
        // D1 步骤 4：trace 挂帧 vt 的 Var——快照（摘出 TraceSet）先于
        // reset_var_state，火从快照触发（同 call_proc 清场形态）。
        if self.n_trace_hosts != 0 {
            let fi = self.frames.len() - 1;
            let traced: Vec<(String, String, Box<super::vararena::TraceSet>)> = {
                let frame = self.frames.last_mut().expect("teardown frame");
// perf-lint:expect(PERF001, reason = "teardown sweep name list — per-call teardown path (阶段 4 候选)")
// perf-lint:expect(PERF004, reason = "shared compiled ByteCode identity across cache entries — Rc sharing is the design (O(1) clone + ptr_eq memo)")
                let keys: Vec<Rc<str>> = frame
                    .vt
                    .order_entries()
                    .filter(|(_, v)| v.traces.is_some())
                    .map(|(k, _)| Rc::from(k))
                    .collect();
                let mut out = Vec::new();
                for k in keys {
                    if let Some(v) = frame.vt.get_mut(k.as_ref()) {
                        if let Some(t) = v.traces.take() {
// perf-lint:expect(PERF012, reason = "result-list element construction — the per-item allocation IS the output value, not loop waste")
                            out.push((k.to_string(), format!("F{}:{}", fi, k), t));
                        }
                    }
                }
                // 摘出即宿主消亡（含 lingering 空集）——宿主计数对账。
                self.n_trace_hosts -= out.len();
                out
            };
            if !traced.is_empty() {
                if let Some(frame) = self.frames.last_mut() {
                    frame.reset_var_state();
                    frame.consts = None;
                }
                let saved_info = self.err_info.take();
                let saved_fresh = std::mem::take(&mut self.err_fresh);
                let saved_raised = std::mem::take(&mut self.err_code_raised);
                let saved_pending = self.err_pending_top.take();
                let saved_chain = std::mem::take(&mut self.err_pending_chain);
                for (tname, stamp, set) in &traced {
                    // 同 call_proc 清场：注册后链接过的名字解析键已变，
                    // F 记录不触发（离场），解析目标上的记录在席触发。
                    if self.trace_stamp_of(tname) == *stamp {
                        let _ = self.fire_trace_snapshot(stamp, tname, None, "unset", Some(set), true);
                    } else {
                        let _ = self.fire_traces(tname, None, "unset");
                    }
                }
                self.err_info = saved_info;
                self.err_fresh = saved_fresh;
                self.err_pending_chain = saved_chain;
                self.err_code_raised = saved_raised;
                self.err_pending_top = saved_pending;
            }
        }

        self.jit_frame_epilogue_pop(prev_namespace);
        self.call_depth -= 1;

        // return -code 解码（call_proc 同款）。
        Some(match result {
            Ok(v) => Ok(v),
            Err(e) => {
                if e.is_return() {
                    match &e {
                        Error::ControlFlow { level, value, error_info, error_code, .. } => {
                            // D-6：-errorcode 仅在实际 error 完成时落全局。
                            if let Some(code) = error_code {
                                if *level == 1 {
                                    let _ = self.set_var("::errorCode", Value::from_str(code));
                                    self.err_code_raised = true;
                                }
                            }
                            let val = value.clone().unwrap_or_default();
                            match *level {
                                0 => Ok(val),
                                n if n < 0 => Ok(val),
                                1 => {
                                    if let Some(info) = error_info {
                                        if !info.is_empty() {
                                            // 帧边界物化：本帧不加 procedure
                                            // 帧，首个调用方站点设 INNER。
        
                                            self.err_force_inner = true;
                                        }
                                        self.err_info = Some(info.clone());
                                        self.err_fresh = false;
                                    }
                                    if let Some(info) = error_info {
                                        let _ = self.set_var("::errorInfo", Value::from_str(info));
                                    }
                                    Err(Error::ControlFlow {
                                        kind: crate::error::ControlFlow::Error,
                                        value: Some(val),
                                        level: 1,
                                        error_info: error_info.clone(),
                                        error_code: error_code.clone(),
                                    })
                                }
                                3 => Err(Error::ControlFlow {
                                    kind: crate::error::ControlFlow::Break,
                                    value: Some(val),
                                    level: 1,
                                    error_info: None,
                                    error_code: None,
                                }),
                                4 => Err(Error::ControlFlow {
                                    kind: crate::error::ControlFlow::Continue,
                                    value: Some(val),
                                    level: 1,
                                    error_info: None,
                                    error_code: None,
                                }),
                                // 已物化原码（level 槽 ≥5）原样穿透。
                                _ => Err(e),
                            }
                        }
                        _ => Ok(Value::empty()),
                    }
                } else {
                    Err(e)
                }
            }
        })
    }

    /// 精简帧出口的弹帧+池归还+trace 键清理（epilogue 共用；命名空间
    /// 恢复由调用方持有 prev_namespace）。
// perf-lint:expect(PERF001, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    fn jit_frame_epilogue_pop(&mut self, prev_namespace: perf_guard::SymId) {
        // The frame's `global`/`upvar #0` links die with it (d27 p21).
        self.drop_frame_global_links(self.frames.len() - 1);
        let popped_idx = self.frames.len();
        let mut popped = self.frames.pop().unwrap();
        // Frame-scoped `array default` entries die with the frame (their
        // stamp keys embed the frame index; a recycled frame must not
        // inherit them).
        if !self.array_defaults.is_empty() {
            let prefix = format!("F{}:", popped_idx);
            self.array_defaults.retain(|k, _| !k.starts_with(&prefix));
        }
        popped.reset_var_state();
        popped.consts = None;
        popped.upvars.clear();
        popped.local_procs.clear();
        popped.deferred_scripts.clear();
        popped.slots.clear();
        popped.slot_aliased.clear();
        popped.has_aliased = false;
        popped.link_keys.clear();
        popped.slot_table = None;
        popped.compiled = None;
        popped.proc_name = None;
        popped.unit_file = None;
        popped.unit_base = 0;
        popped.lambda_term = None;
        popped.is_ns_frame = false;
        popped.call_src = None;
        popped.call_span = rtcl_parser::SrcSpan { start: 0, end: 0 };
        popped.level0.clear();
        if popped.tailcall.is_some() {
            popped.tailcall = None;
        }
        if self.frame_pool.len() < 32 {
            self.frame_pool.push(popped);
        }
        // D1 步骤 4：帧 trace 随 reset_var_state 清空（挂 vt 的 Var），
        // 无键可漏。`array startsearch` iterations and mutation stamps
        // belong to the frame: a proc that returns without `donesearch`
        // must not leak them into the next call reusing this frame index.
        // D1 步骤 3：搜索/戳键 = 宿主 VarRef——帧宿主随帧出清。
        if !self.array_searches.is_empty() || !self.array_stamps.is_empty() {
            let dead = super::vararena::TableId::Frame(self.frames.len() as u32);
            let frame_host = |k: &super::vararena::VarRef| {
                matches!(&k.table, super::vararena::TableId::Array(h) if h.table == dead)
            };
            self.array_searches.retain(|k, _| !frame_host(k));
            self.array_stamps.retain(|k, _| !frame_host(k));
        }
        self.current_namespace = prev_namespace;
    }
}
