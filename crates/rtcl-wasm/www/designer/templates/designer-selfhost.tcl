# 自举：设计模式分件设计（命令通道构建）

ui::surface .shell.world -title "" -width 1584 -height 828 -x 8 -y 56 -z 0
ui::surface .shell.tools -title "工具" -width 320 -height 600 -x 8 -y 64 -z 5 -dock left
ui::surface .shell.map -title "鸟瞰图" -width 200 -height 220 -x 1370 -y 64 -z 6 -dock right
ui::surface .shell.insp -title "属性监视器" -width 200 -height 400 -x 1370 -y 292 -z 7 -dock right
ui::surface .shell.code -title "代码工具" -width 1584 -height 176 -x 8 -y 692 -z 8 -dock bottom
ui::column .shell.tools.column1
ui::row .shell.tools.column1.row1 -gap 6
ui::button .shell.tools.column1.row1.button1 -text "结构"
ui::button .shell.tools.column1.row1.button2 -text "组件"
ui::button .shell.tools.column1.row1.button3 -text "脚本"
ui::tree .shell.tools.column1.tree1 -path /tree
ui::text .shell.tools.column1.text1 -text "命令表（行动作 → 命令注册表）" -variant caption
ui::table .shell.tools.column1.table1 -path /commands -columns "name group" -rowactions "run {applyCommand}"
ui::column .shell.map.column1
ui::kv .shell.map.column1.kv1 -path /map -keys "frames zoom workspace"
ui::trace .shell.map.column1.trace1 -path /map/trace
ui::column .shell.insp.column1
ui::kv .shell.insp.column1.kv1 -path /inspView -keys "kind path text variant weight command"
ui::divider .shell.insp.column1.divider1
ui::form .shell.insp.column1.form1 -path /inspEdit -schema "{\"type\":\"object\",\"properties\":{\"kind\":{\"type\":\"string\",\"title\":\"类型\"},\"text\":{\"type\":\"string\",\"title\":\"文本\"},\"variant\":{\"type\":\"string\",\"title\":\"样式\"}},\"required\":\[\"kind\",\"text\"]}" -command "@applyInsp"
ui::confirm .shell.insp.column1.confirm1 -danger true -preview "{\"what\":\"删除 .s.body.pods\",\"rows\":2}" -command "@delete"
ui::column .shell.code.column1
ui::row .shell.code.column1.row1 -gap 6
ui::button .shell.code.column1.row1.button1 -text "代码"
ui::button .shell.code.column1.row1.button2 -text "布局模式"
ui::button .shell.code.column1.row1.button3 -text "事件连线"
ui::field .shell.code.column1.row1.field1 -label "过滤" -path /filter
ui::checkbox .shell.code.column1.row1.checkbox1 -label "自动应用" -path /auto
ui::button .shell.code.column1.row1.button4 -text "应用" -command "@applyCode"
ui::log .shell.code.column1.log1 -path /events
ui::on .shell.tools.column1.table1 rowclick selectCommand

# ── 模型数据（组件订阅同一份路径）──
# /tree 可能被宿主 design-sync 写成整树 JSON 标量——重建子树前先摘除
ui::model unset /tree
ui::model set /tree/shell/frames 6
ui::model set /tree/shell/widgets 50
ui::model set /tree/surfaces/topbar ".shell.topbar (z=100)"
ui::model set /tree/surfaces/world ".shell.world (z=0)"
ui::model set /tree/surfaces/tools ".shell.tools (z=5)"
ui::model set /tree/surfaces/map ".shell.map (z=6)"
ui::model set /tree/surfaces/insp ".shell.insp (z=7)"
ui::model set /tree/surfaces/code ".shell.code (z=8)"
ui::model set /commands/0 {{"name":"surface.create","group":"surface"}}
ui::model set /commands/1 {{"name":"widget.setProp","group":"widget"}}
ui::model set /commands/2 {{"name":"project.load","group":"project"}}
ui::model set /commands/3 {{"name":"history.undo","group":"history"}}
ui::model set /rate/0 {{"t":"00","v":6}}
ui::model set /rate/1 {{"t":"06","v":11}}
ui::model set /rate/2 {{"t":"12","v":9}}
ui::model set /rate/3 {{"t":"18","v":14}}
ui::model set /map/frames 6
ui::model set /map/zoom "100%"
ui::model set /map/workspace "工作区 1"
ui::model set /map/trace/0 {{"name":"design_load","start_ms":0,"dur_ms":42,"children":[{"name":"parse","start_ms":2,"dur_ms":8},{"name":"capture","start_ms":12,"dur_ms":18}]}}
ui::model set /inspView {"kind":"Text","path":".shell.topbar.row1.text2","text":"自举设计稿"}
ui::model set /insp/text "自举设计稿"
ui::model set /insp/variant h3
ui::model set /insp/weight 1
ui::model set /inspEdit/kind Text
ui::model set /inspEdit/text "自举设计稿"
ui::model set /inspEdit/variant h3
ui::model set /events/0 {{"level":"info","text":"10:00:01 分件：topbar 五段各自成 surface"}}
ui::model set /events/1 {{"level":"info","text":"10:00:02 工具/鸟瞰/监视器/代码窗口就绪"}}
ui::model set /events/2 {{"level":"info","text":"10:00:03 工作区 1-4 分件设计后组合"}}
ui::model set /events/3 {{"level":"info","text":"10:00:04 全部组件经命令通道创建"}}


# ── 交互命令（command 作为接口，绑定真实 TS handler）──
# @ws1-4/@undo/@redo/@zoomout/@zoomin/@fit/@agent/@color 不定义
# Tcl proc：经 ui.tcl unknown → _host 桥直接复用 designer
# 注册表的真实 TS handler（store.installHostHandlers）。
# 以下为本稿专属动作（导出包由 commands.ts 实现）：
proc @applyCode {} { ui::model set /events/5 {{"level":"info","text":"10:00:05 代码已应用（重投影）"}} }
proc @applyInsp {} { ui::model set /events/5 {{"level":"info","text":"10:00:05 属性已应用"}} }
proc @delete {} { ui::model set /events/5 {{"level":"warn","text":"10:00:05 已删除 .s.body.pods（2 行）"}} }
proc applyCommand {} { ui::model set /events/5 {{"level":"info","text":"10:00:05 命令已执行"}} }
proc selectCommand {} { ui::model set /events/5 {{"level":"info","text":"10:00:05 已选中命令"}} }

ui::surface .shell.topbar -title "" -width 1584 -height 48 -x 0 -y 0 -z 300 -dock top
ui::row .shell.topbar.row1 -gap 8 -height 32 -items center
ui::text .shell.topbar.row1.text1 -text "r rtcl 设计器" -variant h3
ui::button .shell.topbar.row1.button1 -text "↶" -command "@undo"
ui::button .shell.topbar.row1.button2 -text "↷" -command "@redo"
ui::button .shell.topbar.row1.button3 -text "▣" -command "@design.mode"
ui::button .shell.topbar.row1.button4 -text + -command "@surface.new"
ui::button .shell.topbar.row1.button5 -text 1 -command "@ws1"
ui::button .shell.topbar.row1.button6 -text 2 -command "@ws2"
ui::button .shell.topbar.row1.button7 -text 3 -command "@ws3"
ui::button .shell.topbar.row1.button8 -text 4 -command "@ws4"
ui::text .shell.topbar.row1.text2 -text "自举设计稿" -variant h3 -weight 1
ui::text .shell.topbar.row1.text3 -text "97 条记录 · 50 组件 · 6 窗体" -variant caption -path /meta/text
ui::button .shell.topbar.row1.button9 -text "● Agent" -command "@agent"
ui::button .shell.topbar.row1.button10 -text "−" -command "@zoomout"
ui::text .shell.topbar.row1.text4 -text 100% -variant caption -path /zoom
ui::button .shell.topbar.row1.button11 -text + -command "@zoomin"
ui::button .shell.topbar.row1.button12 -text "适配" -command "@fit"
ui::button .shell.topbar.row1.button13 -text "■" -command "@color"
ui::button .shell.topbar.row1.button14 -text "☰"

# ── 活绑定数据与缩放命令 ──
ui::model set /meta/text "97 条记录 · 50 组件 · 6 窗体"
ui::model set /zoom "100%"


