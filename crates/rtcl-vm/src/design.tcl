# design::* —— 设计捕获的 IR 组装端（docs/UI-DESIGNER.md §3 天窗③）。
#
# 解释器只交事实：capture 记录（行号/span/原文/argv 求值值）经
# post_event 泵入 __capture（Rust 侧 capture_event_script 生成事件
# 脚本，双引号词转义）。哪些命令进 widget 树、kind/children/events
# 校验由已加载 packs 的词表决定（UI-GENUI-PACKS.md §4/§6）——本文件
# v1 只做事实累积与原样取用，kind 白名单与 IR 形状细化随 D-M2（packs
# 接入）。纯 Tcl，原生与 wasm 都可用。
#
# 加载流程（宿主侧，见 rtcl-wasm design_load）：capture_arm_next +
# eval（编译+VM 路径）+ capture_take → 逐条 post_event → pump_events
# → to_json / ir 取用。JSON 转义共用 ui.tcl 的 ::ui::_json_escape
# （宿主保证 ui.tcl 先于本文件加载）。

namespace eval ::rtcl::design {
    # 事件序累积：每条 {line start end rawText arg1 arg2 ...}（span =
    # 根脚本字节区间 [start,end)；argv 为求值后的值）。
    variable IR {}
}

# ::rtcl::design::__capture line start end rawText ?arg arg ...?
# capture_event_script 的落点；一行一记录，append-only（契约 §2 I3）。
proc ::rtcl::design::__capture {line start end root rawText args} {
    variable IR
    lappend IR [list $line $start $end $root $rawText {*}$args]
}

# 清空累积（每轮载入前调用；Rust 侧缓冲 capture_take 自清）。
proc ::rtcl::design::reset {} {
    variable IR
    set IR {}
}

# 取累积 IR（每条 {line start end rawText argv...}；capture 序即分派
# 序）。命令替换的内层记录 span 嵌套于外层——消费侧按 start 排序跳
# 嵌套（round-trip 测试的 splice 同款）。
proc ::rtcl::design::ir {} {
    variable IR
    return $IR
}

# ::rtcl::design::to_json —— IR → JSON 数组串（设计器 wasm 桥出口，
# docs/UI-DESIGNER.md §2）。每元素：
#   {"line":N,"start":N,"end":N,"text":"...","argv":[...]}
# text/argv 逐串走 ::ui::_json_escape（手写转义，不依赖 json dynmod）。
proc ::rtcl::design::to_json {} {
    variable IR
    set parts [list]
    foreach rec $IR {
        lassign $rec line start end root rawText
        set words [list]
        foreach a [lrange $rec 5 end] {
            lappend words "\"[::ui::_json_escape $a]\""
        }
        lappend parts [format \
            "\{\"line\":%d,\"start\":%d,\"end\":%d,\"root\":%d,\"text\":\"%s\",\"argv\":\[%s\]\}" \
            $line $start $end $root [::ui::_json_escape $rawText] [join $words {,}]]
    }
    return "\[[join $parts {,}]\]"
}
