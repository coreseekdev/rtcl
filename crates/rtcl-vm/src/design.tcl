# design::* —— 设计捕获的 IR 组装端（docs/UI-DESIGNER.md §3 天窗③）。
#
# 解释器只交事实：capture 记录（行号/原文/argv 求值值）经 post_event
# 泵入 __capture（Rust 侧 capture_event_script 生成事件脚本，双引号
# 词转义）。哪些命令进 widget 树、kind/children/events 校验由已加载
# packs 的词表决定（UI-GENUI-PACKS.md §4/§6）——本文件 v1 只做事实
# 累积与原样取用，kind 白名单与 IR 形状细化随 D-M2（packs 接入）。
# 纯 Tcl，原生与 wasm 都可用。

namespace eval ::rtcl::design {
    # 事件序累积：每条 {line rawText arg1 arg2 ...}（argv 为求值后的值）。
    variable IR {}
}

# ::rtcl::design::__capture line rawText ?arg arg ...?
# capture_event_script 的落点；一行一记录，append-only（契约 §2 I3）。
proc ::rtcl::design::__capture {line rawText args} {
    variable IR
    lappend IR [list $line $rawText {*}$args]
}

# 清空累积（每轮 capture_begin 前调用；Rust 侧缓冲各自清空）。
proc ::rtcl::design::reset {} {
    variable IR
    set IR {}
}

# 取累积 IR（每条 {line rawText argv...}；capture 序即行序）。
# 设计器前端按 CaptureRecord.text_span 排序投影（span 在 Rust 侧）。
proc ::rtcl::design::ir {} {
    variable IR
    return $IR
}
