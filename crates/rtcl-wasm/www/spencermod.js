// spencermod.js — Spencer 全集侧模块（wasm）装载胶水 + ::regexp/::regsub
// 语义 wrapper（单一注册源：rtcl-worker.js 与 dynmod-test.html 共用，
// 各宿主 handle 只 register 一次，勿重复注册）。
//
// 结构（git history（原 HANDOFF §10tredecimus））：
//   - www/spencermod.wasm = native 同源 Spencer 引擎侧模块（零 JS 直调表槽
//     ABI：rtcl_mod_call(0)=exec 跨度表、rtcl_mod_call(1)=about 分析面；
//     native 输出逐字段对齐，oracle = specs/regex/about-probes.tcl rtcl 侧基线）。
//   - SPENCER_SETUP_TCL = wrapper proc 全选项面（选项解析、变量写入、
//     regsub 替换、-about 按 native 输出形组装）。
//   - setupSpencerMod(handle, opts) = fetch/instantiate → allocWasmSlot +
//     table.set(rtcl_mod_call) + registerWasmModule → load + wrapper 安装；
//     opts.wasmBytes 供 node 测试链注入字节。失败 → 返回 false
//     （调用方回退 regexpmod.js 语义子集）。

// 版本参数（页面 goto 带 ?v=）穿透 HTTP/模块缓存层——同 URL 旧缓存
// 可能钉住 wasm。
const params = new URLSearchParams(globalThis.self?.location?.search || '');
const PKG_V = params.get('v') || '';

export const SPENCER_SETUP_TCL = `
proc ::_spencer_match_vals {string spans m ng indices delta} {
  set vals {}
  set base [expr {2 * $m * $ng}]
  for {set g 0} {$g < $ng} {incr g} {
    set cs [lindex $spans [expr {$base + 2 * $g}]]
    set ce [lindex $spans [expr {$base + 2 * $g + 1}]]
    if {$cs < 0} {
      if {$indices} { lappend vals [list [expr {-1 + $delta}] [expr {-1 + $delta}]] } else { lappend vals "" }
      continue
    }
    if {$indices} {
      lappend vals [list [expr {$cs + $delta}] [expr {$ce - 1 + $delta}]]
    } else {
      if {$ce > $cs} {
        lappend vals [string range $string $cs [expr {$ce - 1}]]
      } else {
        lappend vals ""
      }
    }
  }
  return $vals
}
# 仅可从 ::regexp 调用：upvar 2 = 越过本 helper 与 ::regexp，直达
# 用户的调用帧（upvar 1 会落在 ::regexp 局部帧上，变量写丢）。
proc ::_spencer_write_vars {capVars vals ng} {
  if {[llength $capVars] == 0} { return }
  upvar 2 [lindex $capVars 0] mv
  set mv [lindex $vals 0]
  set gi 1
  foreach name [lrange $capVars 1 end] {
    upvar 2 $name sv
    if {$gi < $ng} { set sv [lindex $vals $gi] } else { set sv "" }
    incr gi
  }
}
proc ::_spencer_parse_opts {argsVar bools withStart extra} {
  upvar 1 $argsVar args
  array set o [list]
  foreach b $bools { set o($b) 0 }
  set o(start) 0
  set i 0
  set n [llength $args]
  while {$i < $n} {
    set a [lindex $args $i]
    if {[lsearch -exact $bools [string range $a 1 end]] >= 0 && [string index $a 0] eq "-"} {
      set o([string range $a 1 end]) 1
      if {$a eq "-line"} { set o(lineanchor) 1; set o(linestop) 1 }
    } elseif {$withStart && $a eq "-start"} {
      incr i
      if {$i >= $n} { error "missing argument to \\"-start\\"" }
      set o(start) [lindex $args $i]
    } elseif {$a eq "--"} {
      incr i
      break
    } elseif {[string index $a 0] eq "-"} {
      error "bad option \\"$a\\": must be -about, -all, -expanded, -indices, -inline, -line, -linestop, -lineanchor, -nocase, -start, or --"
    } else {
      break
    }
    incr i
  }
  set o(rest) [lrange $args $i end]
  return [array get o]
}
proc ::regexp {args} {
  set p [::_spencer_parse_opts args [list nocase line lineanchor linestop expanded all inline indices about] 1 0]
  array set o $p
  set rest $o(rest)
  if {[llength $rest] < 2 && !$o(about)} {
    error {wrong # args: should be "regexp ?switches? exp string ?matchVar? ?subMatchVar ...?"}
  }
  set exp [lindex $rest 0]
  set string [lindex $rest 1]
  set capVars [lrange $rest 2 end]
  if {$o(about)} {
    # native -about 输出形：numGroups + flags（specs/regex/about-probes.tcl
    # rtcl 侧基线逐字段对齐）。分析位由 spencermod about 导出提供
    # （compile_with_options + ast 分析 + 词法扫描，native cmd_regexp
    # -about 分支同构）；flags 的 0/1/multi 列表形在此组装。
    if {[llength $rest] < 1} {
      error {wrong # args: should be "regexp ?-option ...? exp string ?matchVar? ?subMatchVar ...?"}
    }
    set aflags [expr {$o(nocase) + 2 * $o(linestop) + 4 * $o(lineanchor) + 8 * $o(expanded)}]
    set r [::spencermod::about [lindex $rest 0] $aflags]
    set ng [lindex $r 0]
    set fl [lrange $r 1 end]
    set flagStr ""
    if {[llength $fl] == 1} { set flagStr [lindex $fl 0] }
    if {[llength $fl] > 1} { set flagStr $fl }
    return [list $ng $flagStr]
  }
  set flags [expr {$o(nocase) + 2 * $o(linestop) + 4 * $o(lineanchor) + 8 * $o(expanded)}]
  set r [::spencermod::exec $exp $string $flags $o(start) $o(all)]
  set nm [lindex $r 0]
  set ng [lindex $r 1]
  set spans [lrange $r 2 end]
  if {$nm == 0} { return 0 }
  # 虚拟起点（-start 越过串尾）：索引按原始 -start 计（native
  # index_delta 同）。
  set charLen [string length $string]
  set eff [expr {$o(start) < $charLen ? $o(start) : $charLen}]
  set delta [expr {$o(start) - $eff}]
  if {$o(all) && $o(inline)} {
    set out {}
    for {set m 0} {$m < $nm} {incr m} {
      foreach v [::_spencer_match_vals $string $spans $m $ng 0 $delta] { lappend out $v }
    }
    return $out
  }
  if {$o(all) && $o(indices)} {
    set out {}
    for {set m 0} {$m < $nm} {incr m} {
      foreach v [::_spencer_match_vals $string $spans $m $ng 1 $delta] { lappend out $v }
    }
    return $out
  }
  if {$o(all)} {
    # 变量取**末匹配**（native set_match_var_groups 同），返回计数
    set vals [::_spencer_match_vals $string $spans [expr {$nm - 1}] $ng 0 $delta]
    ::_spencer_write_vars $capVars $vals $ng
    return $nm
  }
  if {$o(inline)} { return [::_spencer_match_vals $string $spans 0 $ng 0 $delta] }
  if {$o(indices)} {
    set pairs [::_spencer_match_vals $string $spans 0 $ng 1 $delta]
    if {[llength $capVars] > 0} {
      ::_spencer_write_vars $capVars $pairs $ng
      return 1
    }
    return $pairs
  }
  set vals [::_spencer_match_vals $string $spans 0 $ng 0 $delta]
  ::_spencer_write_vars $capVars $vals $ng
  return 1
}
proc ::_spencer_expand {spec vals} {
  set out ""
  set i 0
  set L [string length $spec]
  set bs [format %c 92]
  while {$i < $L} {
    set c [string index $spec $i]
    if {$c eq "&"} {
      append out [lindex $vals 0]
      incr i
    } elseif {$c eq $bs && $i + 1 < $L} {
      set nx [string index $spec [expr {$i + 1}]]
      if {$nx >= "0" && $nx <= "9"} {
        append out [lindex $vals $nx]
        incr i 2
      } elseif {$nx eq $bs} {
        append out $bs
        incr i 2
      } else {
        append out $c
        incr i
      }
    } else {
      append out $c
      incr i
    }
  }
  return $out
}
proc ::regsub {args} {
  set p [::_spencer_parse_opts args [list nocase all expanded line lineanchor linestop] 1 0]
  array set o $p
  set rest $o(rest)
  if {[llength $rest] < 3} {
    error {wrong # args: should be "regsub ?switches? exp string subSpec varName"}
  }
  set exp [lindex $rest 0]
  set string [lindex $rest 1]
  set subSpec [lindex $rest 2]
  set varName [lindex $rest 3]
  set flags [expr {$o(nocase) + 2 * $o(linestop) + 4 * $o(lineanchor) + 8 * $o(expanded) + 16}]
  set r [::spencermod::exec $exp $string $flags $o(start) 1]
  set nm [lindex $r 0]
  set ng [lindex $r 1]
  set spans [lrange $r 2 end]
  set out ""
  set pos 0
  for {set m 0} {$m < $nm} {incr m} {
    set cb [lindex $spans [expr {2 * $m * $ng}]]
    set ce [lindex $spans [expr {2 * $m * $ng + 1}]]
    if {$cb < 0} { continue }
    if {$cb > $pos} { append out [string range $string $pos [expr {$cb - 1}]] }
    set vals [::_spencer_match_vals $string $spans $m $ng 0 0]
    append out [::_spencer_expand $subSpec $vals]
    set pos $ce
  }
  if {$pos < [string length $string]} { append out [string range $string $pos end] }
  if {$varName eq ""} { return $nm }
  upvar 1 $varName v
  set v $out
  return $nm
}
`;
export async function setupSpencerMod(handle, opts = {}) {
  let sp;
  const wasmUrl = 'spencermod.wasm' + (PKG_V ? '?v=' + PKG_V : '');
  const raw = opts.rawExports || null;
  const directReady =
    raw &&
    raw.__indirect_function_table instanceof WebAssembly.Table &&
    typeof raw.rtcl_dynmod_slot_index === 'function' &&
    typeof raw.rtcl_dynmod_arg_count === 'function' &&
    typeof raw.rtcl_dynmod_arg_len === 'function' &&
    typeof raw.rtcl_dynmod_arg_byte === 'function' &&
    typeof raw.rtcl_dynmod_out_byte === 'function' &&
    typeof raw.rtcl_dynmod_out_i32 === 'function';
  if (!directReady) {
    console.warn('[worker] spencermod requires zero-JS direct table ABI (rawExports)');
    return false;
  }
  const imports = {
    rtcl: {
      rtcl_arg_count: raw.rtcl_dynmod_arg_count,
      rtcl_arg_len: raw.rtcl_dynmod_arg_len,
      rtcl_arg_byte: raw.rtcl_dynmod_arg_byte,
      rtcl_out_byte: raw.rtcl_dynmod_out_byte,
      rtcl_out_i32: raw.rtcl_dynmod_out_i32,
    },
  };
  try {
    if (opts.wasmBytes) {
      // node 测试链：wasm 字节直接注入（node fetch 不支持相对/文件 URL）。
      sp = (await WebAssembly.instantiate(opts.wasmBytes, imports)).instance.exports;
    } else {
      const res = await WebAssembly.instantiateStreaming(fetch(wasmUrl), imports);
      sp = res.instance.exports;
    }
  } catch (e) {
    const buf = await (await fetch(wasmUrl)).arrayBuffer();
    sp = (await WebAssembly.instantiate(buf, imports)).instance.exports;
  }
  // Zero-JS direct path: patch guest table slot + register command-table
  // runtime module; guest `_wasm_dynmod_call` invokes module.rtcl_mod_call
  // via call_indirect and streams args/result through raw guest exports.
  if (directReady && typeof sp.rtcl_mod_call === 'function' &&
      typeof handle.allocWasmSlot === 'function' &&
      typeof handle.registerWasmModule === 'function') {
    let slot = null;
    let orig = null;
    try {
      slot = handle.allocWasmSlot();
      const idx = Number(raw.rtcl_dynmod_slot_index(slot));
      if (!Number.isInteger(idx) || idx < 0 || idx >= raw.__indirect_function_table.length) {
        throw new Error(`rtcl_dynmod_slot_index(${slot}) = ${idx}`);
      }
      orig = raw.__indirect_function_table.get(idx);
      raw.__indirect_function_table.set(idx, sp.rtcl_mod_call);
      handle.registerWasmModule('spencermod', slot, {
        '::spencermod::exec': 0,
        '::spencermod::about': 1,
      });
      handle.exec('load spencermod');
      handle.exec(SPENCER_SETUP_TCL);
      if (handle.exec('namespace which -command ::regexp') &&
          handle.exec('namespace which -command ::regsub')) {
        return true;
      }
      throw new Error('direct wrapper install did not expose ::regexp/::regsub');
    } catch (e) {
      console.warn('[worker] spencermod direct ABI failed:', e && e.message);
      if (slot !== null) {
        try {
          if (orig !== null) raw.__indirect_function_table.set(Number(raw.rtcl_dynmod_slot_index(slot)), orig);
          if (typeof handle.freeWasmSlot === 'function') handle.freeWasmSlot(slot);
          if (typeof handle.unregisterRuntimeModule === 'function') handle.unregisterRuntimeModule('spencermod');
        } catch { /* best effort rollback */ }
      }
    }
  }
  return false;
}
