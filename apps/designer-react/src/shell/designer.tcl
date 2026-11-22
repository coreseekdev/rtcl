# designer.tcl —— 设计器壳层（真自举）：chrome 即设计数据
#
# 载入：ShellHost 经 design_load 渲染为屏幕固定 chrome；
# 按钮 `-command @name` 绑定宿主真实 TS handler（store.installHostHandlers）。
# 活数据：/tree /inspView /meta/* /map/* 由 designer design-sync 实时写入。
# 布局：topbar/工具条用 -dock top/bottom；其余 -x/-y 固定。

# ── 组件函数 ──
proc tbBtn {path label cmd} {
  ui::button $path -text $label -command $cmd
}

# ── topbar：dock top，全宽 48px ──
ui::surface .shellTopbar -title "" -x 0 -y 0 -width 100 -height 48 -z 300 -dock top
ui::row .shellTopbar.c -items center -gap 8 -height 32 -pad 8
ui::text .shellTopbar.c.logo -text "r rtcl 设计器" -variant h3
tbBtn .shellTopbar.c.undo "↶" @undo
tbBtn .shellTopbar.c.redo "↷" @redo
ui::divider .shellTopbar.c.d1
tbBtn .shellTopbar.c.design "▣" @design.mode
tbBtn .shellTopbar.c.new "+" @surface.new
tbBtn .shellTopbar.c.w1 1 @ws1
tbBtn .shellTopbar.c.w2 2 @ws2
tbBtn .shellTopbar.c.w3 3 @ws3
tbBtn .shellTopbar.c.w4 4 @ws4
ui::text .shellTopbar.c.title -text 未命名 -variant h3 -weight 1
ui::text .shellTopbar.c.meta -text 就绪 -variant caption -path /meta/status
ui::button .shellTopbar.c.agent -text "● Agent" -command @agent
ui::button .shellTopbar.c.zoomout -text "−" -command @zoomout
ui::text .shellTopbar.c.zoom -text 100% -variant caption -path /meta/zoom
ui::button .shellTopbar.c.zoomin -text "+" -command @zoomin
ui::button .shellTopbar.c.fit -text 适配 -command @fit
ui::button .shellTopbar.c.color -text "■" -command @color
ui::button .shellTopbar.c.menu -text "☰" -command @menu

# ── 左工具：dock left，tab 按钮驱动真实面板切换；树 = 活设计树 ──
ui::surface .shellTools -title "" -x 0 -y 48 -width 320 -height 500 -z 210 -dock left
ui::column .shellTools.c -gap 4 -pad 8
ui::row .shellTools.c.tabs -gap 4
ui::button .shellTools.c.tabs.t1 -text 结构 -command @panel.tree
ui::button .shellTools.c.tabs.t2 -text 组件 -command @panel.palette
ui::tree .shellTools.c.tree -path /tree -weight 1

# ── 属性监视器：右下，绑定 /inspView 快照 ──
ui::surface .shellInsp -title "" -x 1300 -y 300 -width 300 -height 320 -z 210 -dock right
ui::column .shellInsp.c -gap 4 -pad 8
ui::text .shellInsp.c.head -text 属性监视器 -variant caption
ui::kv .shellInsp.c.kv -path /inspView -keys {kind path text variant weight}

# ── 鸟瞰指标：右上 ──
ui::surface .shellMap -title "" -x 1300 -y 56 -width 300 -height 120 -z 210 -dock right
ui::kv .shellMap.kv -path /map -keys {frames zoom}

# ── 代码工具：dock bottom，事件日志 ──
ui::surface .shellCode -title "" -x 0 -y 700 -width 100 -height 200 -z 210 -dock bottom
ui::column .shellCode.c -gap 4 -pad 8
ui::row .shellCode.c.tabs -gap 4
ui::button .shellCode.c.tabs.t1 -text 代码 -command @panel.code
ui::button .shellCode.c.tabs.t2 -text 布局模式 -command @panel.layout
ui::button .shellCode.c.tabs.t3 -text 事件连线 -command @panel.wire
ui::log .shellCode.c.log -path /events -weight 1

# ── 初始模型（design-sync 会持续覆盖为真实状态）──
ui::model set /meta/status ready
ui::model set /meta/zoom 100%
ui::model set /meta/text 就绪
ui::model set /map/frames 0
ui::model set /map/zoom 100%
ui::model set /events/0 {{"level":"info","text":"壳层由 designer.tcl 驱动（真自举）"}}
