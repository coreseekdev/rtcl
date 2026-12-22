hot_lane!(op;
            // ── Stack ───────────────────────────────────────────────
            OpCode::PushConst(idx) => { op_push_const(st, code, *idx); Ok(()) },
            OpCode::PushConstWide(idx) => { op_push_const_wide(st, code, *idx); Ok(()) },
            OpCode::StrMap => {
                let inputv = st.pop_val();
                let mapv = st.pop_val();
                let mapping = super::commands::list::strict_list(interp, &mapv)?;
                if mapping.len() % 2 != 0 {
                    super::commands::list::set_error_code(
                        interp,
                        ec::TCL_OPERATION_MAP_UNBALANCED,
                    );
                    return Err(super::commands::list::tcl_err("char map list unbalanced"));
                }
                let (sources, targets): (Vec<&str>, Vec<&str>) = mapping
                    .chunks_exact(2)
                    .map(|c| (c[0].as_str(), c[1].as_str()))
                    .unzip();
                if sources.is_empty() {
                    st.stack.push(inputv);
                } else {
                    let result =
                        super::commands::string_cmds::string_map(inputv.as_str(), &sources, &targets, false);
                    st.stack.push(Value::new_string_no_rep(&result));
                }
                Ok(())
            },
            OpCode::StrMatch => {
                let b = st.pop_val();
                let a = st.pop_val();
                st.stack
                    .push(Value::from_bool(crate::interp::glob_match(a.as_str(), b.as_str())));
                Ok(())
            },
            OpCode::StrEqual => {
                let b = st.pop_val();
                let a = st.pop_val();
                let host_eq = match (a.host_str_handle(), b.host_str_handle()) {
                    (Some(ha), Some(hb)) => {
                        crate::host_string::with_backing(|bk| bk.equal(ha, hb))
                    }
                    _ => None,
                };
                let eq = host_eq.unwrap_or_else(|| a.as_str() == b.as_str());
                st.stack.push(Value::from_bool(eq));
                Ok(())
            },
            OpCode::StrCompare => {
                let b = st.pop_val();
                let a = st.pop_val();
                let ord = super::commands::string_cmds::external_str_cmp(a.as_str(), b.as_str());
                st.stack.push(Value::from_int(ord as i8 as i64));
                Ok(())
            },
            OpCode::StrLast => {
                let hayv = st.pop_val();
                let needlev = st.pop_val();
                let hay = hayv.as_str();
                let needle = needlev.as_str();
                let total = hayv.char_len();
                let pos = if needle.is_empty() || needle.len() > hay.len() {
                    -1
                } else {
                    super::commands::string_cmds::str_rfind(hay, needle, hay.len())
                        .map(|at| {
                            super::commands::string_cmds::char_index_of_byte(hay, at, total) as i64
                        })
                        .unwrap_or(-1)
                };
                st.stack.push(Value::from_int(pos));
                Ok(())
            },
            OpCode::StrFirst => {
                let hayv = st.pop_val();
                let needlev = st.pop_val();
                let hay = hayv.as_str();
                let needle = needlev.as_str();
                let len = hayv.char_len();
                let pos = if needle.is_empty() || needle.len() > hay.len() {
                    -1
                } else {
                    hay.find(needle)
                        .map(|at| {
                            super::commands::string_cmds::char_index_of_byte(hay, at, len) as i64
                        })
                        .unwrap_or(-1)
                };
                st.stack.push(Value::from_int(pos));
                Ok(())
            },
            OpCode::StrUpper => {
                let sv = st.pop_val();
                let out = sv.as_str().to_uppercase();
                st.stack.push(super::commands::string_cmds::string_op_result(&sv, &out));
                Ok(())
            },
            OpCode::StrLower => {
                let sv = st.pop_val();
                let out = sv.as_str().to_lowercase();
                st.stack.push(super::commands::string_cmds::string_op_result(&sv, &out));
                Ok(())
            },
            OpCode::StrReplace => {
                let newv = st.pop_val();
                let lastv = st.pop_val();
                let firstv = st.pop_val();
                let mut sv = st.pop_val();
                sv.set_string_from_any();
                let str_val = sv.as_str();
                let total = sv.char_len();
                let len = total as i64;
                let first_raw =
                    super::commands::list::require_index(interp, firstv.as_str(), total)?;
                let last_raw =
                    super::commands::list::require_index(interp, lastv.as_str(), total)?;
                let end = len - 1;
                if last_raw < 0 || first_raw > end || last_raw < first_raw {
                    st.stack.push(super::commands::string_cmds::string_op_result(&sv, str_val));
                } else {
                    let first = first_raw.max(0).min(len) as usize;
                    let tail = (last_raw.min(end) + 1).max(0).min(len) as usize;
                    let new_str = newv.as_str();
                    let bs = super::commands::string_cmds::char_byte_offset(str_val, first, total);
                    let be = super::commands::string_cmds::char_byte_offset(str_val, tail, total);
                    let mut result = String::with_capacity(str_val.len() + new_str.len());
                    result.push_str(&str_val[..bs]);
                    result.push_str(new_str);
                    result.push_str(&str_val[be..]);
                    st.stack.push(super::commands::string_cmds::string_op_result(&sv, &result));
                }
                Ok(())
            },
            OpCode::StrRepeat => {
                let countv = st.pop_val();
                let sv = st.pop_val();
                let str_val = sv.as_str();
                let count = super::commands::string_cmds::generic_int_count(interp, &countv)?;
                if count < 0 || str_val.is_empty() {
                    st.stack.push(Value::empty());
                } else {
                    let total = (count as u128)
                        .checked_mul(str_val.len() as u128)
                        .filter(|&t| t <= (i64::MAX - 1) as u128)
                        .ok_or_else(|| {
                            super::commands::list::code_err(
                                interp,
                                ec::TCL_MEMORY,
                                format!(
                                    "max size for a Tcl value ({} bytes) exceeded",
                                    i64::MAX
                                ),
                            )
                        })?;
                    if total > super::commands::list::MAX_VALUE_BYTES as u128 {
                        return Err(super::commands::list::code_err(
                            interp,
                            ec::TCL_MEMORY,
                            format!("string size overflow: unable to alloc {total} bytes"),
                        ));
                    }
                    let total = total as usize;
                    let mut out = String::new();
                    out.try_reserve(total)
                        .map_err(|_| super::commands::list::out_of_memory(interp, total))?;
                    for _ in 0..count {
                        out.push_str(str_val);
                    }
                    st.stack.push(super::commands::string_cmds::string_op_result(&sv, &out));
                }
                Ok(())
            },
            OpCode::StrRange => {
                let endv = st.pop_val();
                let startv = st.pop_val();
                let sv = st.pop_val();
                let len = sv.char_len();
                let start = super::commands::list::require_index(interp, startv.as_str(), len)?
                    .max(0);
                let end = super::commands::list::require_index(interp, endv.as_str(), len)?
                    .min(len as i64 - 1);
                if start > end || start >= len as i64 {
                    st.stack.push(Value::empty());
                } else {
                    let bs = super::commands::string_cmds::char_byte_offset(
                        sv.as_str(),
                        start as usize,
                        len,
                    );
                    let be = super::commands::string_cmds::char_byte_offset(
                        sv.as_str(),
                        end as usize + 1,
                        len,
                    );
                    st.stack.push(super::commands::string_cmds::string_slice_result(
                        &sv,
                        sv.as_str(),
                        bs,
                        be,
                    ));
                }
                Ok(())
            },
            OpCode::StrIndex => {
                let idx = st.pop_val();
                let sv = st.pop_val();
                let index = idx.as_str();
                let total = sv.char_len();
                let end_value = if super::commands::list::index_is_from_end(index) {
                    total
                } else {
                    0
                };
                match super::commands::list::parse_tcl_index(index, end_value) {
                    Some(i) if i >= 0 => {
                        let found = if sv.as_str().is_ascii() {
                            sv.as_str().as_bytes().get(i as usize).map(|b| *b as char)
                        } else if (i as usize) * 2 <= total {
                            sv.as_str().chars().nth(i as usize)
                        } else {
                            let off = super::commands::string_cmds::char_byte_offset(
                                sv.as_str(),
                                i as usize,
                                total,
                            );
                            sv.as_str()[off..].chars().next()
                        };
                        st.stack.push(
                            found.map_or_else(Value::empty, super::commands::string_cmds::char_value),
                        );
                        Ok(())
                    }
                    Some(_) => {
                        st.stack.push(Value::empty());
                        Ok(())
                    }
                    None => Err(super::commands::list::bad_index(interp, index)),
                }
            },
            OpCode::ListConcat => {
                let b = st.pop_val();
                let a = st.pop_val();
                let r = super::commands::list::concat_operands(&[a, b]);
                st.stack.push(r);
                Ok(())
            },
            OpCode::StrCat => {
                let b = st.pop_val();
                let a = st.pop_val();
                let r = super::commands::string_cmds::string_cat_operands(&[a, b]);
                st.stack.push(r);
                Ok(())
            },
            OpCode::LSearch => {
                let pat = st.pop_val();
                let list = st.pop_val();
                let r = super::commands::list_sort::lsearch_default(interp, &list, &pat)?;
                st.stack.push(r);
                Ok(())
            },
            OpCode::ArrayExists => {
                let nv = st.pop_val();
                let name = if nv.lazy_len().is_none() { nv.as_str() } else { "" };
                super::commands::array::array_trace_hook(interp, name)?;
                let ex = super::commands::array::array_alive(interp, name);
                st.stack.push(Value::from_bool(ex));
                Ok(())
            },
            OpCode::ArraySize => {
                let nv = st.pop_val();
                let name = if nv.lazy_len().is_none() { nv.as_str() } else { "" };
                super::commands::array::array_trace_hook(interp, name)?;
                let n = interp.array_element_count(name).unwrap_or(0) as i64;
                st.stack.push(Value::from_int(n));
                Ok(())
            },
            OpCode::ArrayNames => {
                let nv = st.pop_val();
                let name = if nv.lazy_len().is_none() { nv.as_str() } else { "" };
                super::commands::array::array_trace_hook(interp, name)?;
                if super::commands::array::is_env_array_name(name) {
                    interp.env_array_refresh();
                }
                let names: Vec<Value> = interp
                    .array_element_names(name)
                    .into_iter()
                    .map(|e| Value::from_str(&e))
                    .collect();
                st.stack.push(Value::from_list(&names));
                Ok(())
            },
            OpCode::InfoExists => {
                let nv = st.pop_val();
                let r = interp.exists_firing(nv.as_str());
                st.stack.push(Value::from_bool(r));
                Ok(())
            },
            OpCode::StrIs(class) => {
                let v = st.pop_val();
                let r = super::commands::string_cmds::string_is_fold(interp, *class, v)?;
                st.stack.push(r);
                Ok(())
            },
            OpCode::StrTitle => {
                let sv = st.pop_val();
                let out = super::commands::string_cmds::title_string(sv.as_str());
                st.stack.push(out);
                Ok(())
            },
            OpCode::DictValues => {
                let dv = st.pop_val();
                let entries = super::commands::dict::borrow_dict(interp, &dv)?;
                let mut out = Vec::with_capacity(entries.len());
                for (_, v) in entries.iter() {
                    out.push(v.clone());
                }
                st.stack.push(Value::from_list_cached(out));
                Ok(())
            },
            OpCode::DictKeys => {
                let dv = st.pop_val();
                let entries = super::commands::dict::borrow_dict(interp, &dv)?;
                let mut out = Vec::with_capacity(entries.len());
                for (k, _) in entries.iter() {
                    out.push(Value::from_str(k));
                }
                st.stack.push(Value::from_list_cached(out));
                Ok(())
            },
            OpCode::DictExists => {
                let keyv = st.pop_val();
                let dv = st.pop_val();
                let exists = super::commands::dict::borrow_dict(interp, &dv)
                    .is_ok_and(|e| e.contains_key(keyv.as_str()));
                st.stack.push(Value::from_bool(exists));
                Ok(())
            },
            OpCode::DictSize => {
                let dv = st.pop_val();
                let entries = super::commands::dict::parse_dict(interp, &dv)?;
                st.stack.push(Value::from_int(entries.len() as i64));
                Ok(())
            },
            OpCode::DictGet => {
                let keyv = st.pop_val();
                let dictv = st.pop_val();
                let keys = [keyv];
                match super::commands::dict::dict_lookup(interp, &dictv, &keys)? {
                    Ok(v) => st.stack.push(v),
                    Err(k) => return Err(super::commands::dict::dict_get_missing(interp, k)),
                }
                Ok(())
            },
            OpCode::ListReplace => {
                let elem = st.pop_val();
                let lastv = st.pop_val();
                let firstv = st.pop_val();
                let sv = st.pop_val();
                let (list, len) = super::commands::list::list_input(interp, &sv)?;
                let first = super::commands::list::require_index(interp, firstv.as_str(), len)?
                    .clamp(0, len as i64) as usize;
                let last =
                    super::commands::list::require_index(interp, lastv.as_str(), len)?
                        .min(len as i64 - 1);
                let suffix_start = if last >= first as i64 {
                    (last + 1) as usize
                } else {
                    first
                };
                let out = if let Some(list) = list {
                    let mut result = Vec::with_capacity(list.len() + 1);
                    result.extend(list[..first].iter().cloned());
                    result.push(elem);
                    result.extend(list[suffix_start..].iter().cloned());
                    Value::from_list(&result)
                } else {
                    let total = first + 1 + len.saturating_sub(suffix_start);
                    super::commands::list::splice_lazy(
                        &sv,
                        len,
                        first,
                        suffix_start,
                        std::slice::from_ref(&elem),
                        total,
                    )
                };
                st.stack.push(out);
                Ok(())
            },
            OpCode::ListInsert => {
                let elem = st.pop_val();
                let indexv = st.pop_val();
                let sv = st.pop_val();
                let (list, len) = super::commands::list::list_input(interp, &sv)?;
                let index =
                    super::commands::list::require_index(interp, indexv.as_str(), len + 1)?
                        .clamp(0, len as i64) as usize;
                let out = if let Some(list) = list {
                    let mut result = Vec::with_capacity(list.len() + 1);
                    result.extend(list[..index].iter().cloned());
                    result.push(elem);
                    result.extend(list[index..].iter().cloned());
                    Value::from_list(&result)
                } else {
                    super::commands::list::splice_lazy(
                        &sv,
                        len,
                        index,
                        index,
                        std::slice::from_ref(&elem),
                        len + 1,
                    )
                };
                st.stack.push(out);
                Ok(())
            },
            OpCode::ListRange => {
                let lastv = st.pop_val();
                let firstv = st.pop_val();
                let sv = st.pop_val();
                let (list, len) = super::commands::list::list_input(interp, &sv)?;
                let first_raw =
                    super::commands::list::require_index(interp, firstv.as_str(), len)?;
                let last_raw = super::commands::list::require_index(interp, lastv.as_str(), len)?;
                let first = first_raw.max(0);
                let last = last_raw.min(len as i64 - 1);
                let out = if !(first <= last && (first as usize) < len) {
                    Value::empty()
                } else if let Some(list) = list {
                    Value::from_list(&list[first as usize..=last as usize])
                } else if let Some(series) = sv.series() {
                    Value::from_series(series.slice(first, last))
                } else {
                    super::commands::list::lazy_window(&sv, first, last)
                };
                st.stack.push(out);
                Ok(())
            },
            OpCode::ListIndex => {
                let idx = st.pop_val();
                let cur = st.pop_val();
                let idx_str = idx.as_str();
                let found = if let Some(n) = cur.lazy_len() {
                    let raw = super::commands::list::require_index(interp, idx_str, n)?;
                    if raw >= 0 && (raw as usize) < n {
                        cur.lazy_get(raw as usize).unwrap_or_else(Value::empty)
                    } else {
                        Value::empty()
                    }
                } else {
                    let list = super::commands::list::strict_list_cow(interp, &cur)?;
                    let raw = super::commands::list::require_index(interp, idx_str, list.len())?;
                    if raw >= 0 && (raw as usize) < list.len() {
                        list[raw as usize].clone()
                    } else {
                        Value::empty()
                    }
                };
                st.stack.push(found);
                Ok(())
            },
            OpCode::ListLength => {
                let v = st.pop_val();
                let n = if let Some(n) = v.lazy_len() {
                    n
                } else if v.is_unparsed_empty_str() {
                    0
                } else {
                    super::commands::list::strict_list_cow(interp, &v)?.len()
                };
                st.stack.push(Value::from_int(n as i64));
                Ok(())
            },
            OpCode::StrLen => {
                let v = st.pop_val();
                st.stack.push(Value::from_int(v.char_len() as i64));
                Ok(())
            },
            OpCode::PushEmpty => { st.stack.push(Value::empty()); Ok(()) },
            OpCode::PushInt(n) => { st.stack.push(Value::from_int(*n)); Ok(()) },
            OpCode::PushTrue => { st.stack.push(Value::from_bool(true)); Ok(()) },
            OpCode::PushFalse => { st.stack.push(Value::from_bool(false)); Ok(()) },
            OpCode::Pop => {
                if st.stack.pop().is_some() {
                    Ok(())
                } else {
                    Err(Error::runtime("stack underflow", crate::error::ErrorCode::Generic))
                }
            },
            OpCode::Dup => op_dup(st),
            // ── Variables ───────────────────────────────────────────
            OpCode::LoadVar(idx) => op_load_var(interp, code, st, *idx),
            OpCode::StoreVar(idx) => op_store_var(interp, code, st, *idx, true),
            OpCode::StoreVarStk => op_store_var_stk(interp, st),
            OpCode::StoreVarPop(idx) => op_store_var(interp, code, st, u32::from(*idx), false),
            OpCode::IncrVar(idx, amount) => op_incr_var(interp, code, st, *idx, *amount),
            // 语句窗口四 op 不进热径 match——`_` 兜底已把它们路由到
            // exec_op 的表分派臂。本 match 的形状与基线逐字节同（代码
            // 增量会挪动 LLVM 内联预算：micro 矩阵 +2-5% 指令数漂移的
            // 定位，见 BASELINE 深水区节），窗口 op 每迭代至多一次，
            // exec_op 的 call+二次分派可忽略。
            OpCode::LoadLocal(slot) => op_load_local(interp, code, st, *slot),
            OpCode::StoreLocal(slot) => op_store_local(interp, code, st, *slot),
            OpCode::StoreLocalPop(slot) => op_store_local_pop(interp, code, st, *slot),
            OpCode::IncrLocal(slot, amount) => op_incr_local(interp, code, st, *slot, *amount),
            OpCode::IncrLocalLocal(slot, amount_slot) => op_incr_local_local(interp, code, st, *slot, *amount_slot),
            // ── Slot superinstructions ──────────────────────────────
            OpCode::AddSlotSlot(a, b) => op_add_slot_slot(interp, code, st, *a, *b),
            OpCode::AddSlotImm(a, k) => op_add_slot_imm(interp, code, st, *a, *k),
            OpCode::CmpSlotSlot(a, b, cc) => op_cmp_slot_slot(interp, code, st, *a, *b, *cc),
            OpCode::CmpSlotImm(a, k, cc) => op_cmp_slot_imm(interp, code, st, *a, *k, *cc),
            OpCode::AddVarVar(a, b) => op_add_var_var(interp, code, st, *a, *b),
            OpCode::AddVarImm(a, k) => op_add_var_imm(interp, code, st, *a, *k),
            OpCode::CmpVarVar(a, b, cc) => op_cmp_var_var(interp, code, st, *a, *b, *cc),
            OpCode::CmpVarImm(a, k, cc) => op_cmp_var_imm(interp, code, st, *a, *k, *cc),
            // ── Fused slot pairs (the `fuse_slot_pairs` windows) ────
            OpCode::CmpSlotSlotJumpTrue(a, b, cc, t) => op_cmp_ss_jump(interp, code, st, *a, *b, *cc, *t, true),
            OpCode::CmpSlotSlotJumpFalse(a, b, cc, t) => op_cmp_ss_jump(interp, code, st, *a, *b, *cc, *t, false),
            OpCode::CmpSlotImmJumpTrue(a, k, cc, t) => op_cmp_si_jump(interp, code, st, *a, *k, *cc, *t, true),
            OpCode::CmpSlotImmJumpFalse(a, k, cc, t) => op_cmp_si_jump(interp, code, st, *a, *k, *cc, *t, false),
            OpCode::CmpVarVarJumpTrue(a, b, cc, t) => op_cmp_vv_jump(interp, code, st, *a, *b, *cc, *t, true),
            OpCode::CmpVarVarJumpFalse(a, b, cc, t) => op_cmp_vv_jump(interp, code, st, *a, *b, *cc, *t, false),
            OpCode::CmpVarImmJumpTrue(a, k, cc, t) => op_cmp_vi_jump(interp, code, st, *a, *k, *cc, *t, true),
            OpCode::CmpVarImmJumpFalse(a, k, cc, t) => op_cmp_vi_jump(interp, code, st, *a, *k, *cc, *t, false),
            OpCode::LappendSlotSlot(src, dst) => op_lappend_slot_slot(interp, code, *src, *dst),
            OpCode::LappendVarVar(src, dst) => op_lappend_var_var(interp, code, *src, *dst),
            OpCode::IncrVarPop(idx, amount) => op_incr_var_pop(interp, code, *idx, *amount),
            OpCode::BeginCmdSubMark(site) => op_begin_cmd_sub_mark(interp, code, st, *site),
            OpCode::ExprMarkBeginCmd(site) => op_expr_mark_begin_cmd(interp, code, st, *site),
            OpCode::BeginCmdPushConst(site, idx) => op_begin_cmd_push_const(interp, code, st, *site, *idx),
            OpCode::SubEndStoreLocalPop(slot) => op_sub_end_store_local_pop(interp, code, st, *slot),
            OpCode::SubEndStoreVarPop(idx) => op_sub_end_store_var_pop(interp, code, st, *idx),
            OpCode::SubEndReturn => op_sub_end_return(interp, code, st),
            OpCode::SwapToNextMark => { op_swap_to_next_mark(interp, code, st); Ok(()) },
            OpCode::ForNextIncrLocal(site, slot, amount, t) => op_for_next_incr_local(interp, code, st, *site, *slot, *amount, *t),
            OpCode::ForNextIncrVar(site, idx, amount, t) => op_for_next_incr_var(interp, code, st, *site, *idx, *amount, *t),
            OpCode::NextMarkBeginCmd(site) => op_next_mark_begin_cmd(interp, code, st, *site),
            OpCode::BeginCmdIncrLocalPop(site, slot, amount) => op_begin_cmd_incr_local_pop(interp, code, st, *site, *slot, *amount),
            OpCode::BeginCmdIncrVarPop(site, idx, amount) => op_begin_cmd_incr_var_pop(interp, code, st, *site, *idx, *amount),
            OpCode::ForeachNextClose(info, body) => op_foreach_next_close(interp, code, st, *info, *body),
            OpCode::SlotSetAddSS { set_site, expr_site, a, b, dst } => op_slot_set_add_ss(interp, code, st, *set_site, *expr_site, *a, *b, *dst),
            OpCode::VarSetAddVV { set_site, expr_site, a, b, dst } => op_var_set_add_vv(interp, code, st, *set_site, *expr_site, *a, *b, *dst),
            OpCode::PushConstSubMark(idx) => { op_push_const_sub_mark(interp, st, code, *idx); Ok(()) },
            OpCode::SubSlotImm(a, k) => op_sub_slot_imm(interp, code, st, *a, *k),
            OpCode::SubEndDynCall(argc) => hot_sub_end_dyn_call(interp, code, st, *argc),
            OpCode::IncrLocalPop(slot, amount) => op_incr_local_pop(interp, code, *slot, *amount),
            // ── Arithmetic / comparison ─────────────────────────────
            OpCode::Add => arith(st, '+'),
            OpCode::Sub => arith(st, '-'),
            OpCode::Mul => arith(st, '*'),
            OpCode::Div => arith(st, '/'),
            OpCode::Mod => op_int_mod(st),
            OpCode::Neg => op_neg_stack(st),
            OpCode::Pos => op_pos_stack(st),
            OpCode::ExprPureBegin => { st.expr_pure = true; Ok(()) },
            OpCode::ExprPureEnd => { st.expr_pure = false; Ok(()) },
            OpCode::Eq => push_binop(st, crate::types::expr_ops::op_eq),
            OpCode::Ne => push_binop(st, crate::types::expr_ops::op_ne),
            OpCode::Lt => rel(st, "<"),
            OpCode::Gt => rel(st, ">"),
            OpCode::Le => rel(st, "<="),
            OpCode::Ge => rel(st, ">="),
            OpCode::StrEq => push_binop(st, crate::types::expr_ops::op_str_eq),
            OpCode::StrNe => push_binop(st, crate::types::expr_ops::op_str_ne),
            OpCode::In => op_in_ni(interp, st, true),
            OpCode::Ni => op_in_ni(interp, st, false),
            OpCode::ExprFunc { func, argc } => op_expr_func(interp, code, st, *func, *argc),
            OpCode::CanonExpr => {
                let v = st.pop_val();
                push_ok(st, crate::types::expr::canonicalize_result(v)?)
            },
            OpCode::StrRel(cc) => op_str_rel(st, *cc),
            OpCode::ExprMatch(kind) => op_expr_match(interp, st, *kind),
            OpCode::ExprMatchVars { kind, matchvar, indexvar } => {
                op_expr_match_vars(interp, code, st, *kind, *matchvar, *indexvar)
            },
            OpCode::Concat(n) => { op_concat(st, *n); Ok(()) },
            // ── Control flow ────────────────────────────────────────
            OpCode::Jump(t) => op_jump(interp, st, *t),
            OpCode::JumpTrue(t) => op_jump_if(interp, code, st, *t, true),
            OpCode::JumpFalse(t) => op_jump_if(interp, code, st, *t, false),
            OpCode::JumpRaw(t) => op_jump_raw(interp, st, *t),
            OpCode::JumpTrueRaw(t) => op_jump_if_raw(interp, st, *t, true),
            OpCode::JumpFalseRaw(t) => op_jump_if_raw(interp, st, *t, false),
            // ── Loops / regions ─────────────────────────────────────
            OpCode::LoopEnter { cont, brk } => { op_loop_enter(st, *cont, *brk); Ok(()) },
            OpCode::LoopCond { start, end } => op_loop_cond(st, *start, *end),
            OpCode::LoopExit => op_loop_exit(interp, st),
            OpCode::BodyMark => mark_region(interp, code, st, Region::Body(st.cur_site as u32)),
            OpCode::SwitchArmMark { pat, line } => {
                let _ = mark_region(interp, code, st, Region::SwitchArm(st.cur_site as u32, *pat, *line));
                Ok(())
            },
            OpCode::SwitchArmMarkDyn { line } => {
                let pat = st.pop_val().as_str().to_string();
                let idx = st.dyn_pats.len() as u32;
                st.dyn_pats.push(pat);
                let _ = mark_region(interp, code, st, Region::SwitchArmDyn(st.cur_site as u32, idx, *line));
                Ok(())
            },
            OpCode::BodyMarkFramed => { op_body_mark_framed(interp, code, st); Ok(()) },
            OpCode::NextMark => mark_region(interp, code, st, Region::Next(st.cur_site as u32)),
            OpCode::CondMark => mark_region(interp, code, st, Region::Cond(st.cur_site as u32)),
            OpCode::SubMark => mark_region(interp, code, st, Region::Sub(st.cur_site as u32)),
            OpCode::ExprMark => mark_region(interp, code, st, Region::Expr(st.cur_site as u32)),
            OpCode::SubEnd => { op_sub_end(interp, code, st); Ok(()) },
            OpCode::BeginCmd(site_idx) => op_begin_cmd(interp, code, st, *site_idx),
            // ── Inline foreach / break / continue ───────────────────
            OpCode::ForeachStart { info, next, end } => op_foreach_start(interp, code, st, *info, *next, *end),
            OpCode::DictForStart { info, next, end } => op_dict_for_start(interp, code, st, *info, *next, *end),
            OpCode::ForeachNext { info, body } => op_foreach_next(interp, code, st, *info, *body),
            OpCode::ForeachCollect => { op_foreach_collect(st); Ok(()) },
            OpCode::ForeachEnd => { op_foreach_end(st); Ok(()) },
            OpCode::Break => op_break(interp, st),
            OpCode::Continue => op_continue(interp, st),
            // ── Return / exit / meta ────────────────────────────────
            OpCode::Return => op_return(interp, st),
            OpCode::Exit(c) => Err(Error::exit(Some(*c))),
            OpCode::Nop | OpCode::Line(_) => Ok(()),
            // Everything else takes the table dispatch.
            _ => exec_op_fallback(interp, code, op, st),
        )
